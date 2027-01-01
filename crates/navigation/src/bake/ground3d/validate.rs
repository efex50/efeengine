//! Steppable validation, quantization, normal slope classification and canonical sorting for
//! 3D ground navigation source geometry.

use efeengine_platform::time::Instant;

use crate::bake::ground3d::storage::release_vec_step;
use crate::bake::ground3d::types::{
    GroundInput, GroundSettingsQ, NormalizedGround3D, NormalizedLink3D, NormalizedTri, SourceFlags, SurfaceRole, Triangle3,
    normal_passes_slope,
};
use crate::bake::types::{BakeError, BakeLimits, GroundInputError};
use crate::units::{AabbQ, MAX_AREAS, NavBounds, NavMode, NavPoint, Quantizer};

// Every `Release` phase gives a finished buffer back one piece per work unit.
enum Phase {
    Triangles { cursor: usize },
    ReleaseRawTris,
    Links { cursor: usize },
    ReleaseRawLinks,
    SortTris(MergeSort<NormalizedTri>),
    ReleaseTriBuffer(Vec<NormalizedTri>),
    SortLinks(MergeSort<NormalizedLink3D>),
    ReleaseLinkBuffer(Vec<NormalizedLink3D>),
    CheckDupLinks { cursor: usize },
    Done,
}

// Bottom-up merge sort. An unmatched final run is copied one item at a time as well.
struct MergeSort<T> {
    width: usize,
    mid: usize,
    end: usize,
    left: usize,
    right: usize,
    out: Vec<T>,
}

impl<T: Ord + Clone> MergeSort<T> {
    fn new(len: usize, limits: BakeLimits, active_bytes: u64) -> Result<Self, BakeError> {
        let mut out = Vec::new();
        reserve(&mut out, len, active_bytes, limits)?;
        Ok(Self { width: 1, mid: 1, end: len.min(2), left: 0, right: 1, out })
    }

    fn step(&mut self, values: &mut Vec<T>) -> bool {
        let len = values.len();
        if len < 2 {
            return true;
        }
        if self.left < self.mid && (self.right >= self.end || values[self.left] <= values[self.right]) {
            self.out.push(values[self.left].clone());
            self.left += 1;
        } else {
            self.out.push(values[self.right].clone());
            self.right += 1;
        }
        if self.left == self.mid && self.right == self.end {
            let mut start = self.end;
            if start == len {
                std::mem::swap(values, &mut self.out);
                self.out.clear();
                self.width *= 2;
                if self.width >= len {
                    return true;
                }
                start = 0;
            }
            self.left = start;
            self.mid = (start + self.width).min(len);
            self.right = self.mid;
            self.end = (self.mid + self.width).min(len);
        }
        false
    }
}

fn bytes_of<T>(count: usize) -> u64 {
    (count as u64).saturating_mul(std::mem::size_of::<T>() as u64)
}

fn reserve<T>(vec: &mut Vec<T>, count: usize, active_bytes: u64, limits: BakeLimits) -> Result<(), BakeError> {
    let value = active_bytes.saturating_add(bytes_of::<T>(count));
    let limit = limits.max_scratch_bytes;
    if value > limit {
        return Err(BakeError::Limit { what: "scratch_bytes", value, limit });
    }
    vec.try_reserve_exact(count).map_err(|_| BakeError::Limit { what: "scratch_bytes", value, limit })
}

/// Resumable normalizer converting raw [`GroundInput`] into canonical [`NormalizedGround3D`].
pub struct NormalizeGround3DJob {
    quantizer: Quantizer,
    settings: GroundSettingsQ,
    explicit_bounds: Option<AabbQ>,
    limits: BakeLimits,
    raw_tris: Vec<Triangle3>,
    raw_links: Vec<crate::graph::region::LinkSpec>,
    tris: Vec<NormalizedTri>,
    links: Vec<NormalizedLink3D>,
    degenerate_dropped: u64,
    excluded_dropped: u64,
    bounds_clipped_dropped: u64,
    phase: Phase,
    work_done: u64,
    estimated_total: u64,
}

impl NormalizeGround3DJob {
    /// Validate header-level config, quantizer, explicit bounds and input caps, then prepare
    /// the resumable per-triangle and per-link normalization state machine.
    pub fn new(input: GroundInput, quantizer: Quantizer, limits: BakeLimits) -> Result<Self, BakeError> {
        limits.validate()?;
        Quantizer::new(quantizer.origin(), quantizer.quanta_per_unit())
            .map_err(|_| BakeError::InvalidConfig { reason: "invalid coordinate quantizer" })?;
        let settings = GroundSettingsQ::from_settings(input.settings, quantizer)?;

        if input.triangles.is_empty() {
            return Err(GroundInputError::EmptyTriangles.into());
        }
        let tri_points = input.triangles.len().checked_mul(3).ok_or(GroundInputError::Overflow { what: "triangle vertex count" })?;
        if tri_points > limits.max_input_points {
            return Err(BakeError::Limit { what: "input_points", value: tri_points as u64, limit: limits.max_input_points as u64 });
        }
        if input.links.len() > limits.max_input_points {
            return Err(BakeError::Limit { what: "input_links", value: input.links.len() as u64, limit: limits.max_input_points as u64 });
        }

        let explicit_bounds = match input.bounds {
            None => None,
            Some(b) => Some(validate_and_quantize_bounds(b, quantizer)?),
        };

        let normalize_and_sort = |len: usize| (len as u64) * u64::from(1 + len.saturating_sub(1).checked_ilog2().map_or(0, |n| n + 1));
        let estimated_total = normalize_and_sort(input.triangles.len()) + normalize_and_sort(input.links.len()) + input.links.len() as u64;
        let raw_bytes = bytes_of::<Triangle3>(input.triangles.capacity())
            .saturating_add(bytes_of::<crate::graph::region::LinkSpec>(input.links.capacity()));
        let mut tris = Vec::new();
        reserve(&mut tris, input.triangles.len(), raw_bytes, limits)?;

        Ok(Self {
            quantizer,
            settings,
            explicit_bounds,
            limits,
            raw_tris: input.triangles,
            raw_links: input.links,
            tris,
            links: Vec::new(),
            degenerate_dropped: 0,
            excluded_dropped: 0,
            bounds_clipped_dropped: 0,
            phase: Phase::Triangles { cursor: 0 },
            work_done: 0,
            estimated_total,
        })
    }

    /// Atomic work units completed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total atomic work units.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate heap bytes currently held.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let sort = match &self.phase {
            Phase::SortTris(sort) => bytes_of::<NormalizedTri>(sort.out.capacity()),
            Phase::SortLinks(sort) => bytes_of::<NormalizedLink3D>(sort.out.capacity()),
            Phase::ReleaseTriBuffer(out) => bytes_of::<NormalizedTri>(out.capacity()),
            Phase::ReleaseLinkBuffer(out) => bytes_of::<NormalizedLink3D>(out.capacity()),
            _ => 0,
        };
        bytes_of::<Triangle3>(self.raw_tris.capacity())
            .saturating_add(bytes_of::<crate::graph::region::LinkSpec>(self.raw_links.capacity()))
            .saturating_add(bytes_of::<NormalizedTri>(self.tris.capacity()))
            .saturating_add(bytes_of::<NormalizedLink3D>(self.links.capacity()))
            .saturating_add(sort)
    }

    /// Advance normalization by up to `max_work` units, stopping early at `deadline`.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<NormalizedGround3D>, BakeError> {
        let mut remaining = max_work;
        while remaining > 0 {
            if let Some(dl) = deadline
                && remaining < max_work
                && Instant::now() >= dl
            {
                break;
            }
            let current = std::mem::replace(&mut self.phase, Phase::Done);
            match current {
                Phase::Triangles { mut cursor } => {
                    if cursor < self.raw_tris.len() {
                        let tri = self.raw_tris[cursor];
                        if let Some(nt) = normalize_triangle(cursor, tri, self.quantizer, self.settings, self.explicit_bounds)? {
                            self.tris.push(nt);
                        } else if tri.role == SurfaceRole::Excluded {
                            self.excluded_dropped += 1;
                        } else if self.explicit_bounds.is_some()
                            && tri_intersects_bounds(tri, self.quantizer, self.explicit_bounds.unwrap_or_else(empty_aabb)) == Some(false)
                        {
                            self.bounds_clipped_dropped += 1;
                        } else {
                            self.degenerate_dropped += 1;
                        }
                        cursor += 1;
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::Triangles { cursor };
                    } else {
                        self.phase = Phase::ReleaseRawTris;
                    }
                }
                Phase::ReleaseRawTris => {
                    if release_vec_step(&mut self.raw_tris) {
                        let bytes = self.memory_bytes_estimate();
                        reserve(&mut self.links, self.raw_links.len(), bytes, self.limits)?;
                        self.phase = Phase::Links { cursor: 0 };
                    } else {
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::ReleaseRawTris;
                    }
                }
                Phase::Links { mut cursor } => {
                    if cursor < self.raw_links.len() {
                        let nl = NormalizedLink3D::from_link_spec(cursor, &self.raw_links[cursor], self.quantizer)?;
                        self.links.push(nl);
                        cursor += 1;
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::Links { cursor };
                    } else {
                        self.phase = Phase::ReleaseRawLinks;
                    }
                }
                Phase::ReleaseRawLinks => {
                    if release_vec_step(&mut self.raw_links) {
                        self.phase = Phase::SortTris(MergeSort::new(self.tris.len(), self.limits, self.memory_bytes_estimate())?);
                    } else {
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::ReleaseRawLinks;
                    }
                }
                Phase::SortTris(mut sort) => {
                    let done = sort.step(&mut self.tris);
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = if done { Phase::ReleaseTriBuffer(sort.out) } else { Phase::SortTris(sort) };
                }
                Phase::ReleaseTriBuffer(mut out) => {
                    if release_vec_step(&mut out) {
                        let bytes = self.memory_bytes_estimate();
                        self.phase = Phase::SortLinks(MergeSort::new(self.links.len(), self.limits, bytes)?);
                    } else {
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::ReleaseTriBuffer(out);
                    }
                }
                Phase::SortLinks(mut sort) => {
                    let done = sort.step(&mut self.links);
                    self.work_done += 1;
                    remaining -= 1;
                    self.phase = if done { Phase::ReleaseLinkBuffer(sort.out) } else { Phase::SortLinks(sort) };
                }
                Phase::ReleaseLinkBuffer(mut out) => {
                    if release_vec_step(&mut out) {
                        self.phase = Phase::CheckDupLinks { cursor: 1 };
                    } else {
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::ReleaseLinkBuffer(out);
                    }
                }
                Phase::CheckDupLinks { mut cursor } => {
                    if cursor < self.links.len() {
                        let prev = self.links[cursor - 1].id;
                        let cur = self.links[cursor].id;
                        if cur != 0 && cur == prev {
                            return Err(GroundInputError::InvalidLink { link_index: cursor, reason: "duplicate non-zero link id" }.into());
                        }
                        cursor += 1;
                        self.work_done += 1;
                        remaining -= 1;
                        self.phase = Phase::CheckDupLinks { cursor };
                    } else {
                        self.phase = Phase::Done;
                        return Ok(Some(NormalizedGround3D {
                            quantizer: self.quantizer,
                            settings: self.settings,
                            explicit_bounds: self.explicit_bounds,
                            triangles: std::mem::take(&mut self.tris),
                            links: std::mem::take(&mut self.links),
                            degenerate_dropped: self.degenerate_dropped,
                            excluded_dropped: self.excluded_dropped,
                            bounds_clipped_dropped: self.bounds_clipped_dropped,
                            input_hash: [0u8; 32],
                        }));
                    }
                }
                Phase::Done => {
                    return Err(BakeError::InvalidConfig { reason: "normalize job already completed" });
                }
            }
        }
        Ok(None)
    }
}

/// Synchronously normalize a borrowed [`GroundInput`] via [`NormalizeGround3DJob`].
pub(crate) fn normalize_ground3d_blocking(
    input: &GroundInput,
    quantizer: Quantizer,
    limits: BakeLimits,
) -> Result<NormalizedGround3D, BakeError> {
    let mut job = NormalizeGround3DJob::new(input.clone(), quantizer, limits)?;
    loop {
        if let Some(norm) = job.step(u64::MAX, None)? {
            return Ok(norm);
        }
    }
}

fn empty_aabb() -> AabbQ {
    let z = crate::units::QPoint::default();
    AabbQ { min: z, max: z }
}

const fn aabb_intersects(a: AabbQ, b: AabbQ) -> bool {
    a.min.x <= b.max.x && a.max.x >= b.min.x && a.min.y <= b.max.y && a.max.y >= b.min.y && a.min.z <= b.max.z && a.max.z >= b.min.z
}

fn validate_and_quantize_bounds(bounds: NavBounds, quantizer: Quantizer) -> Result<AabbQ, BakeError> {
    if !bounds.min.matches_mode(NavMode::Ground3D) || !bounds.max.matches_mode(NavMode::Ground3D) {
        return Err(GroundInputError::InvalidBounds { reason: "ground3d bounds must be 3D positions" }.into());
    }
    let (Some(bmin), Some(bmax)) = (bounds.min.as_three(), bounds.max.as_three()) else {
        return Err(GroundInputError::InvalidBounds { reason: "ground3d bounds must be 3D positions" }.into());
    };
    if !bmin.is_finite() || !bmax.is_finite() {
        return Err(GroundInputError::InvalidBounds { reason: "bounds must be finite" }.into());
    }
    if bmin.x > bmax.x || bmin.y > bmax.y || bmin.z > bmax.z {
        return Err(GroundInputError::InvalidBounds { reason: "bounds min exceeds max" }.into());
    }
    let min_q = quantizer
        .quantize_point(NavMode::Ground3D, NavPoint::Three(bmin))
        .map_err(|_| GroundInputError::InvalidBounds { reason: "bounds min out of quantized range" })?;
    let max_q = quantizer
        .quantize_point(NavMode::Ground3D, NavPoint::Three(bmax))
        .map_err(|_| GroundInputError::InvalidBounds { reason: "bounds max out of quantized range" })?;
    Ok(AabbQ { min: min_q, max: max_q })
}

fn normalize_triangle(
    tri_index: usize,
    tri: Triangle3,
    quantizer: Quantizer,
    settings: GroundSettingsQ,
    explicit_bounds: Option<AabbQ>,
) -> Result<Option<NormalizedTri>, BakeError> {
    if usize::from(tri.area) >= MAX_AREAS {
        return Err(GroundInputError::InvalidArea { tri_index, area: tri.area }.into());
    }
    let bits = tri.flags.0 & !SourceFlags::TWO_SIDED.0;
    if bits != 0 {
        return Err(GroundInputError::InvalidFlags { tri_index, bits }.into());
    }
    let verts = [tri.a, tri.b, tri.c];
    for (vi, &v) in verts.iter().enumerate() {
        if !v.is_finite() {
            return Err(GroundInputError::NonFiniteCoord { tri_index, vertex_index: vi }.into());
        }
    }
    let mut qs = [crate::units::QPoint::default(); 3];
    for (vi, &v) in verts.iter().enumerate() {
        qs[vi] = quantizer
            .quantize_point(NavMode::Ground3D, NavPoint::Three(v))
            .map_err(|_| GroundInputError::CoordOutOfRange { tri_index, vertex_index: vi })?;
    }
    if tri.role == SurfaceRole::Excluded {
        return Ok(None);
    }

    // Rotate cyclically (preserving winding!) so the lexicographically smallest vertex is first.
    let min_idx = if qs[0] <= qs[1] && qs[0] <= qs[2] {
        0
    } else if qs[1] <= qs[2] {
        1
    } else {
        2
    };
    let (a, b, c) = (qs[min_idx], qs[(min_idx + 1) % 3], qs[(min_idx + 2) % 3]);

    let mut nt =
        NormalizedTri { a, b, c, area: tri.area, role: tri.role.code(), flags: tri.flags.0, walkable: false, source_id: tri.source_id };
    let n = nt.normal_i128();
    if n == (0, 0, 0) {
        return Ok(None);
    }
    if let Some(bounds) = explicit_bounds {
        let tb = nt.bounds();
        if !aabb_intersects(tb, bounds) {
            return Ok(None);
        }
    }

    let slope_normal = if nt.is_two_sided() && n.1 < 0 { (-n.0, -n.1, -n.2) } else { n };
    nt.walkable = tri.role != SurfaceRole::Obstacle && normal_passes_slope(slope_normal, settings.cos_max_slope_sq_q60);
    Ok(Some(nt))
}

fn tri_intersects_bounds(tri: Triangle3, quantizer: Quantizer, bounds: AabbQ) -> Option<bool> {
    let a = quantizer.quantize_point(NavMode::Ground3D, NavPoint::Three(tri.a)).ok()?;
    let b = quantizer.quantize_point(NavMode::Ground3D, NavPoint::Three(tri.b)).ok()?;
    let c = quantizer.quantize_point(NavMode::Ground3D, NavPoint::Three(tri.c)).ok()?;
    let tb = AabbQ {
        min: crate::units::QPoint::new(a.x.min(b.x).min(c.x), a.y.min(b.y).min(c.y), a.z.min(b.z).min(c.z)),
        max: crate::units::QPoint::new(a.x.max(b.x).max(c.x), a.y.max(b.y).max(c.y), a.z.max(b.z).max(c.z)),
    };
    Some(aabb_intersects(tb, bounds))
}
