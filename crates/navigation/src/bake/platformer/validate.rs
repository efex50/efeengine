//! Steppable validation, quantization, polygon triangulation and canonical sorting for
//! [`PlatformInput`].

use std::collections::BTreeSet;

use efeengine_core::math::Vec2;
use efeengine_platform::time::Instant;

use crate::bake::input::{NormalizedLink, action_kind_code, normalize_f32_bits};
use crate::bake::platformer::settings::{
    NormalizedLadder, NormalizedPlatform2D, NormalizedPlatformLink, NormalizedSolid, NormalizedSurface, NormalizedZone2D,
    NormalizedZoneEffect, PlatformSettingsQ,
};
use crate::bake::platformer::types::{
    PlatformBakeConfig, PlatformInput, PlatformInputError, PlatformLadder, PlatformLimits, PlatformLinkSpec, PlatformSolid,
    PlatformSurfaceInput, PlatformZone, PlatformZoneEffect,
};
use crate::bake::types::{BakeError, BakeLimits};
use crate::error::NavError;
use crate::geometry::predicates::{on_segment_i64, orient2d_i32, segments_intersect_closed_i64};
use crate::graph::region::LinkDirection;
use crate::units::{MAX_AREAS, NavMode, QPoint, Quantizer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NormPhase {
    Bounds,
    Surfaces,
    Solids,
    Ladders,
    Zones,
    Links,
    Sort,
    Done,
}

/// Resumable validator/normalizer turning a raw [`PlatformInput`] into [`NormalizedPlatform2D`].
pub struct NormalizePlatformJob {
    input: PlatformInput,
    quantizer: Quantizer,
    settings: PlatformSettingsQ,
    p_limits: PlatformLimits,
    b_limits: BakeLimits,
    phase: NormPhase,
    cursor: usize,
    solid_vertices_seen: usize,
    surfaces: Vec<NormalizedSurface>,
    solids: Vec<NormalizedSolid>,
    ladders: Vec<NormalizedLadder>,
    zones: Vec<NormalizedZone2D>,
    links: Vec<NormalizedPlatformLink>,
    bounds: Option<((i32, i32), (i32, i32))>,
    seen_ladder_ids: BTreeSet<u64>,
    seen_zone_ids: BTreeSet<u64>,
    seen_link_ids: BTreeSet<u64>,
    work_done: u64,
    estimated_total: u64,
}

impl NormalizePlatformJob {
    /// Validate configuration, quantizer, limits and input counts before allocating work buffers.
    pub fn new(input: PlatformInput, quantizer: Quantizer, cfg: PlatformBakeConfig, b_limits: BakeLimits) -> Result<Self, BakeError> {
        b_limits.validate()?;
        if !quantizer.origin().is_finite() {
            return Err(BakeError::InvalidConfig { reason: "quantizer origin must be finite" });
        }
        let settings = PlatformSettingsQ::from_config(cfg, quantizer)?;
        let p_limits = cfg.limits;

        check_limit("surfaces", input.surfaces.len(), p_limits.max_surfaces)?;
        check_limit("solids", input.solids.len(), p_limits.max_solids)?;
        check_limit("ladders", input.ladders.len(), p_limits.max_ladders)?;
        check_limit("zones", input.zones.len(), p_limits.max_zones)?;
        check_limit("links", input.links.len(), p_limits.max_links)?;

        let total_solid_verts = input.solids.iter().try_fold(0usize, |acc, s| {
            let add = match s {
                PlatformSolid::Segment { .. } => 2,
                PlatformSolid::Polygon { vertices, .. } => vertices.len(),
            };
            acc.checked_add(add).ok_or(PlatformInputError::Overflow { what: "solid vertex count" })
        })?;
        check_limit("solid_vertices", total_solid_verts, p_limits.max_solid_vertices)?;

        let est_bytes = estimate_input_bytes(&input);
        if est_bytes > b_limits.max_scratch_bytes {
            return Err(BakeError::Limit { what: "scratch_bytes", value: est_bytes, limit: b_limits.max_scratch_bytes });
        }

        let estimated_total = 1
            + input.surfaces.len() as u64
            + input.solids.len() as u64
            + input.ladders.len() as u64
            + input.zones.len() as u64
            + input.links.len() as u64
            + 1;

        Ok(Self {
            input,
            quantizer,
            settings,
            p_limits,
            b_limits,
            phase: NormPhase::Bounds,
            cursor: 0,
            solid_vertices_seen: 0,
            surfaces: Vec::new(),
            solids: Vec::new(),
            ladders: Vec::new(),
            zones: Vec::new(),
            links: Vec::new(),
            bounds: None,
            seen_ladder_ids: BTreeSet::new(),
            seen_zone_ids: BTreeSet::new(),
            seen_link_ids: BTreeSet::new(),
            work_done: 0,
            estimated_total: estimated_total.max(1),
        })
    }

    /// Completed normalization work units.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Estimated total normalization work units.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch heap footprint in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let mut bytes = (self.surfaces.capacity() * std::mem::size_of::<NormalizedSurface>()) as u64;
        bytes += (self.solids.capacity() * std::mem::size_of::<NormalizedSolid>()) as u64;
        bytes += (self.solid_vertices_seen * 8) as u64;
        bytes += (self.ladders.capacity() * std::mem::size_of::<NormalizedLadder>()) as u64;
        bytes += (self.zones.capacity() * std::mem::size_of::<NormalizedZone2D>()) as u64;
        bytes += (self.links.capacity() * std::mem::size_of::<NormalizedPlatformLink>()) as u64;
        bytes += ((self.seen_ladder_ids.len() + self.seen_zone_ids.len() + self.seen_link_ids.len()) * 32) as u64;
        bytes
    }

    /// Advance normalization by up to `max_work` records, respecting `deadline`.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<NormalizedPlatform2D>, BakeError> {
        let mut remaining = max_work;
        while remaining > 0 {
            if let Some(dl) = deadline
                && remaining < max_work
                && Instant::now() >= dl
            {
                break;
            }
            if let Some(done) = self.step_one()? {
                return Ok(Some(done));
            }
            remaining -= 1;
            self.work_done = self.work_done.saturating_add(1);
            let scratch = self.memory_bytes_estimate();
            if scratch > self.b_limits.max_scratch_bytes {
                return Err(BakeError::Limit { what: "scratch_bytes", value: scratch, limit: self.b_limits.max_scratch_bytes });
            }
        }
        Ok(None)
    }

    fn step_one(&mut self) -> Result<Option<NormalizedPlatform2D>, BakeError> {
        loop {
            match self.phase {
                NormPhase::Bounds => {
                    if let Some(b) = self.input.bounds {
                        let min = quantize_vec2(self.quantizer, b.min, "bounds", 0)?;
                        let max = quantize_vec2(self.quantizer, b.max, "bounds", 0)?;
                        if min.0 >= max.0 || min.1 >= max.1 {
                            return Err(PlatformInputError::InvalidBounds.into());
                        }
                        self.bounds = Some((min, max));
                    }
                    self.phase = NormPhase::Surfaces;
                    self.cursor = 0;
                    return Ok(None);
                }
                NormPhase::Surfaces => {
                    if self.cursor >= self.input.surfaces.len() {
                        self.phase = NormPhase::Solids;
                        self.cursor = 0;
                        continue;
                    }
                    let idx = self.cursor;
                    self.cursor += 1;
                    let s = self.input.surfaces[idx];
                    self.surfaces.push(normalize_surface(s, idx, self.quantizer)?);
                    return Ok(None);
                }
                NormPhase::Solids => {
                    if self.cursor >= self.input.solids.len() {
                        self.phase = NormPhase::Ladders;
                        self.cursor = 0;
                        continue;
                    }
                    let idx = self.cursor;
                    self.cursor += 1;
                    let s = &self.input.solids[idx];
                    let emitted = normalize_solid(s, idx, self.quantizer)?;
                    for part in emitted {
                        if let NormalizedSolid::Convex { ref vertices, .. } = part {
                            self.solid_vertices_seen = self.solid_vertices_seen.saturating_add(vertices.len());
                        }
                        self.solids.push(part);
                    }
                    if self.solids.len() > self.p_limits.max_solid_vertices.max(self.p_limits.max_solids) {
                        return Err(PlatformInputError::LimitExceeded {
                            what: "normalized_solids",
                            value: self.solids.len() as u64,
                            limit: self.p_limits.max_solid_vertices.max(self.p_limits.max_solids) as u64,
                        }
                        .into());
                    }
                    return Ok(None);
                }
                NormPhase::Ladders => {
                    if self.cursor >= self.input.ladders.len() {
                        self.phase = NormPhase::Zones;
                        self.cursor = 0;
                        continue;
                    }
                    let idx = self.cursor;
                    self.cursor += 1;
                    let lad = self.input.ladders[idx];
                    let norm = normalize_ladder(lad, idx, self.quantizer, self.settings, &mut self.seen_ladder_ids)?;
                    self.ladders.push(norm);
                    return Ok(None);
                }
                NormPhase::Zones => {
                    if self.cursor >= self.input.zones.len() {
                        self.phase = NormPhase::Links;
                        self.cursor = 0;
                        continue;
                    }
                    let idx = self.cursor;
                    self.cursor += 1;
                    let z = self.input.zones[idx];
                    let norm_z = normalize_zone(z, idx, self.quantizer, self.settings, &mut self.seen_zone_ids, &mut self.seen_ladder_ids)?;
                    if let NormalizedZoneEffect::Ladder(lad) = norm_z.effect {
                        if self.ladders.len() >= self.p_limits.max_ladders {
                            return Err(PlatformInputError::LimitExceeded {
                                what: "ladders",
                                value: (self.ladders.len() + 1) as u64,
                                limit: self.p_limits.max_ladders as u64,
                            }
                            .into());
                        }
                        self.ladders.push(lad);
                    }
                    self.zones.push(norm_z);
                    return Ok(None);
                }
                NormPhase::Links => {
                    if self.cursor >= self.input.links.len() {
                        self.phase = NormPhase::Sort;
                        self.cursor = 0;
                        continue;
                    }
                    let idx = self.cursor;
                    self.cursor += 1;
                    let l = self.input.links[idx];
                    self.links.push(normalize_link(l, idx, self.quantizer, &mut self.seen_link_ids)?);
                    return Ok(None);
                }
                NormPhase::Sort => {
                    self.surfaces.sort_unstable();
                    self.solids.sort_unstable();
                    self.ladders.sort_unstable();
                    self.zones.sort_unstable();
                    self.links.sort_unstable();
                    self.phase = NormPhase::Done;
                    let out = NormalizedPlatform2D {
                        quantizer: self.quantizer,
                        settings: self.settings,
                        limits: self.p_limits,
                        surfaces: std::mem::take(&mut self.surfaces).into_boxed_slice(),
                        solids: std::mem::take(&mut self.solids).into_boxed_slice(),
                        ladders: std::mem::take(&mut self.ladders).into_boxed_slice(),
                        zones: std::mem::take(&mut self.zones).into_boxed_slice(),
                        links: std::mem::take(&mut self.links).into_boxed_slice(),
                        bounds: self.bounds,
                        input_hash: [0u8; 32],
                    };
                    return Ok(Some(out));
                }
                NormPhase::Done => {
                    return Err(BakeError::InvalidConfig { reason: "platform normalization already completed" });
                }
            }
        }
    }
}

/// Synchronously validate, normalize and canonically hash a [`PlatformInput`].
pub fn normalize_platform_blocking(
    input: &PlatformInput,
    quantizer: Quantizer,
    cfg: PlatformBakeConfig,
    b_limits: BakeLimits,
) -> Result<NormalizedPlatform2D, BakeError> {
    let mut job = NormalizePlatformJob::new(input.clone(), quantizer, cfg, b_limits)?;
    loop {
        if let Some(mut norm) = job.step(u64::MAX, None)? {
            norm.input_hash = crate::bake::platformer::canonical::hash_normalized_platformer(&norm);
            return Ok(norm);
        }
    }
}

fn check_limit(what: &'static str, value: usize, limit: usize) -> Result<(), PlatformInputError> {
    if value > limit { Err(PlatformInputError::LimitExceeded { what, value: value as u64, limit: limit as u64 }) } else { Ok(()) }
}

fn estimate_input_bytes(input: &PlatformInput) -> u64 {
    let mut bytes = (input.surfaces.len() * std::mem::size_of::<NormalizedSurface>()) as u64;
    for s in &input.solids {
        bytes += std::mem::size_of::<NormalizedSolid>() as u64;
        if let PlatformSolid::Polygon { vertices, .. } = s {
            bytes += (vertices.len() * 8) as u64;
        }
    }
    bytes += (input.ladders.len() * std::mem::size_of::<NormalizedLadder>()) as u64;
    bytes += (input.zones.len() * std::mem::size_of::<NormalizedZone2D>()) as u64;
    bytes += (input.links.len() * std::mem::size_of::<NormalizedPlatformLink>()) as u64;
    bytes
}

fn quantize_vec2(q: Quantizer, v: Vec2, kind: &'static str, index: usize) -> Result<(i32, i32), PlatformInputError> {
    if !v.is_finite() {
        return Err(PlatformInputError::NonFiniteCoord { kind, index });
    }
    let origin = q.origin();
    let x = q.quantize_coord(v.x, origin.x).map_err(|e| match e {
        NavError::InvalidArgument => PlatformInputError::NonFiniteCoord { kind, index },
        _ => PlatformInputError::CoordOutOfRange { kind, index },
    })?;
    let y = q.quantize_coord(v.y, origin.y).map_err(|e| match e {
        NavError::InvalidArgument => PlatformInputError::NonFiniteCoord { kind, index },
        _ => PlatformInputError::CoordOutOfRange { kind, index },
    })?;
    Ok((x, y))
}

fn normalize_unit_vec(v: Vec2, index: usize) -> Result<[u32; 2], PlatformInputError> {
    if !v.is_finite() {
        return Err(PlatformInputError::InvalidNormal { index });
    }
    let len_sq = f64::from(v.x) * f64::from(v.x) + f64::from(v.y) * f64::from(v.y);
    if !len_sq.is_finite() || len_sq <= 1.0e-12 {
        return Err(PlatformInputError::InvalidNormal { index });
    }
    let inv = 1.0 / libm::sqrt(len_sq);
    Ok([normalize_f32_bits((f64::from(v.x) * inv) as f32), normalize_f32_bits((f64::from(v.y) * inv) as f32)])
}

fn normalize_surface(s: PlatformSurfaceInput, index: usize, q: Quantizer) -> Result<NormalizedSurface, PlatformInputError> {
    if usize::from(s.area) >= MAX_AREAS {
        return Err(PlatformInputError::InvalidArea { area: s.area });
    }
    let mut qa = quantize_vec2(q, s.a, "surface", index)?;
    let mut qb = quantize_vec2(q, s.b, "surface", index)?;
    if qa == qb {
        return Err(PlatformInputError::DegenerateSurface { index });
    }
    if qa.0 > qb.0 || (qa.0 == qb.0 && qa.1 > qb.1) {
        std::mem::swap(&mut qa, &mut qb);
    }
    let normal_bits = normalize_unit_vec(s.normal, index)?;
    let local_up_bits = normalize_unit_vec(s.local_up, index)?;
    Ok(NormalizedSurface { a: qa, b: qb, normal_bits, local_up_bits, one_way: s.one_way, area: s.area, source_id: s.source_id })
}

fn normalize_solid(s: &PlatformSolid, index: usize, q: Quantizer) -> Result<Vec<NormalizedSolid>, PlatformInputError> {
    match s {
        PlatformSolid::Segment { a, b, area, source_id } => {
            if usize::from(*area) >= MAX_AREAS {
                return Err(PlatformInputError::InvalidArea { area: *area });
            }
            let mut qa = quantize_vec2(q, *a, "solid_segment", index)?;
            let mut qb = quantize_vec2(q, *b, "solid_segment", index)?;
            if qa == qb {
                return Err(PlatformInputError::DegenerateSolid { index });
            }
            if qb < qa {
                std::mem::swap(&mut qa, &mut qb);
            }
            Ok(vec![NormalizedSolid::Segment { a: qa, b: qb, area: *area, source_id: *source_id }])
        }
        PlatformSolid::Polygon { vertices, area, source_id } => {
            if usize::from(*area) >= MAX_AREAS {
                return Err(PlatformInputError::InvalidArea { area: *area });
            }
            let mut ring = Vec::with_capacity(vertices.len());
            for &v in vertices {
                let qp = quantize_vec2(q, v, "solid_polygon", index)?;
                if ring.last().copied() != Some(qp) {
                    ring.push(qp);
                }
            }
            while ring.len() >= 2 && ring.first() == ring.last() {
                ring.pop();
            }
            remove_collinear(&mut ring);
            if ring.len() < 3 {
                return Err(PlatformInputError::DegenerateSolid { index });
            }
            if has_self_intersection(&ring) {
                return Err(PlatformInputError::SelfIntersectingSolid { index });
            }
            let area2 = signed_twice_area(&ring);
            if area2 == 0 {
                return Err(PlatformInputError::DegenerateSolid { index });
            }
            if area2 < 0 {
                ring.reverse();
            }
            if is_convex_ccw(&ring) {
                rotate_min_first(&mut ring);
                Ok(vec![NormalizedSolid::Convex { vertices: ring.into_boxed_slice(), area: *area, source_id: *source_id }])
            } else {
                let tris = ear_clip_ccw(&ring).ok_or(PlatformInputError::DegenerateSolid { index })?;
                Ok(tris
                    .into_iter()
                    .map(|mut tri| {
                        rotate_min_first(&mut tri);
                        NormalizedSolid::Convex { vertices: tri.into_boxed_slice(), area: *area, source_id: *source_id }
                    })
                    .collect())
            }
        }
    }
}

fn normalize_ladder(
    l: PlatformLadder,
    index: usize,
    q: Quantizer,
    settings: PlatformSettingsQ,
    seen: &mut BTreeSet<u64>,
) -> Result<NormalizedLadder, PlatformInputError> {
    if !l.half_width.is_finite() || l.half_width < 0.0 {
        return Err(PlatformInputError::InvalidLadder { index, reason: "half_width must be finite and >= 0" });
    }
    if settings.ladder_speed_bits == 0.0f32.to_bits() {
        return Err(PlatformInputError::InvalidLadder { index, reason: "ladder_speed must be > 0 when ladders are present" });
    }
    if l.id != 0 && !seen.insert(l.id) {
        return Err(PlatformInputError::DuplicateId { kind: "ladder", id: l.id });
    }
    let bottom = quantize_vec2(q, l.bottom, "ladder_bottom", index)?;
    let top = quantize_vec2(q, l.top, "ladder_top", index)?;
    if top.1 <= bottom.1 {
        return Err(PlatformInputError::InvalidLadder { index, reason: "ladder top.y must be strictly above bottom.y" });
    }
    let half_width_q =
        q.quantize_extent_ceil(l.half_width).map_err(|_| PlatformInputError::InvalidLadder { index, reason: "half_width out of range" })?;
    let direction = match l.direction {
        LinkDirection::Forward => 0,
        LinkDirection::Both => 1,
    };
    Ok(NormalizedLadder { id: l.id, bottom, top, half_width_q, direction, required_capabilities: l.required_capabilities })
}

fn normalize_zone(
    z: PlatformZone,
    index: usize,
    q: Quantizer,
    settings: PlatformSettingsQ,
    seen_zones: &mut BTreeSet<u64>,
    seen_ladders: &mut BTreeSet<u64>,
) -> Result<NormalizedZone2D, PlatformInputError> {
    if z.id != 0 && !seen_zones.insert(z.id) {
        return Err(PlatformInputError::DuplicateId { kind: "zone", id: z.id });
    }
    let min = quantize_vec2(q, z.min, "zone_min", index)?;
    let max = quantize_vec2(q, z.max, "zone_max", index)?;
    if min.0 > max.0 || min.1 > max.1 {
        return Err(PlatformInputError::InvalidZone { index, reason: "zone min must be <= max" });
    }
    let effect = match z.effect {
        PlatformZoneEffect::Area(a) => {
            if usize::from(a) >= MAX_AREAS {
                return Err(PlatformInputError::InvalidArea { area: a });
            }
            NormalizedZoneEffect::Area(a)
        }
        PlatformZoneEffect::Block => NormalizedZoneEffect::Block,
        PlatformZoneEffect::RequireCapabilities(m) => NormalizedZoneEffect::RequireCapabilities(m),
        PlatformZoneEffect::PreferredTakeoff => NormalizedZoneEffect::PreferredTakeoff,
        PlatformZoneEffect::ForbiddenTakeoff => NormalizedZoneEffect::ForbiddenTakeoff,
        PlatformZoneEffect::PreferredLanding => NormalizedZoneEffect::PreferredLanding,
        PlatformZoneEffect::ForbiddenLanding => NormalizedZoneEffect::ForbiddenLanding,
        PlatformZoneEffect::NoDrop => NormalizedZoneEffect::NoDrop,
        PlatformZoneEffect::Ladder(lad) => NormalizedZoneEffect::Ladder(normalize_ladder(lad, index, q, settings, seen_ladders)?),
        PlatformZoneEffect::Custom(t) => NormalizedZoneEffect::Custom(t),
    };
    Ok(NormalizedZone2D { priority: z.priority, id: z.id, min, max, effect })
}

fn normalize_link(
    pl: PlatformLinkSpec,
    index: usize,
    q: Quantizer,
    seen: &mut BTreeSet<u64>,
) -> Result<NormalizedPlatformLink, PlatformInputError> {
    let l = pl.spec;
    if usize::from(l.area) >= MAX_AREAS {
        return Err(PlatformInputError::InvalidArea { area: l.area });
    }
    if l.id != 0 && !seen.insert(l.id) {
        return Err(PlatformInputError::DuplicateId { kind: "link", id: l.id });
    }
    if !l.from.matches_mode(NavMode::Platform2D) || !l.to.matches_mode(NavMode::Platform2D) {
        return Err(PlatformInputError::InvalidLink { index, reason: "link endpoints must be NavPoint::Two" });
    }
    let from = q.quantize_point(NavMode::Platform2D, l.from).map_err(|e| match e {
        NavError::InvalidArgument => PlatformInputError::NonFiniteCoord { kind: "link_from", index },
        _ => PlatformInputError::CoordOutOfRange { kind: "link_from", index },
    })?;
    let to = q.quantize_point(NavMode::Platform2D, l.to).map_err(|e| match e {
        NavError::InvalidArgument => PlatformInputError::NonFiniteCoord { kind: "link_to", index },
        _ => PlatformInputError::CoordOutOfRange { kind: "link_to", index },
    })?;
    let initial_velocity_bits = match l.initial_velocity {
        None => None,
        Some(v) => {
            let Some(v2) = v.as_two() else {
                return Err(PlatformInputError::InvalidLink { index, reason: "initial_velocity must be NavPoint::Two" });
            };
            if !v2.is_finite() {
                return Err(PlatformInputError::InvalidLink { index, reason: "initial_velocity must be finite" });
            }
            Some([normalize_f32_bits(v2.x), normalize_f32_bits(v2.y)])
        }
    };
    let snap_horizontal_q = q
        .quantize_extent_ceil(l.snap_extent.horizontal)
        .map_err(|_| PlatformInputError::InvalidLink { index, reason: "invalid snap_extent.horizontal" })?;
    let snap_up_q = q
        .quantize_extent_ceil(l.snap_extent.up)
        .map_err(|_| PlatformInputError::InvalidLink { index, reason: "invalid snap_extent.up" })?;
    let snap_down_q = q
        .quantize_extent_ceil(l.snap_extent.down)
        .map_err(|_| PlatformInputError::InvalidLink { index, reason: "invalid snap_extent.down" })?;
    let direction = match l.direction {
        LinkDirection::Forward => 0,
        LinkDirection::Both => 1,
    };
    Ok(NormalizedPlatformLink {
        link: NormalizedLink {
            id: l.id,
            from,
            to,
            direction,
            kind_code: action_kind_code(l.kind),
            area: l.area,
            traversal_cost: l.traversal_cost,
            required_capabilities: l.required_capabilities,
            initial_velocity_bits,
            duration_ticks: l.duration_ticks,
            user_tag: l.user_tag,
            snap_horizontal_q,
            snap_up_q,
            snap_down_q,
            enabled: l.enabled,
        },
        validated_physics: pl.validated_physics,
    })
}

fn signed_twice_area(ring: &[(i32, i32)]) -> i128 {
    let mut sum = 0i128;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        sum += i128::from(a.0) * i128::from(b.1) - i128::from(b.0) * i128::from(a.1);
    }
    sum
}

fn is_convex_ccw(ring: &[(i32, i32)]) -> bool {
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        let c = ring[(i + 2) % n];
        if orient2d_i32(a, b, c) <= 0 {
            return false;
        }
    }
    true
}

fn remove_collinear(ring: &mut Vec<(i32, i32)>) {
    let mut changed = true;
    while changed && ring.len() >= 3 {
        changed = false;
        let n = ring.len();
        for i in 0..n {
            let prev = ring[(i + n - 1) % n];
            let cur = ring[i];
            let next = ring[(i + 1) % n];
            if orient2d_i32(prev, cur, next) == 0
                && on_segment_i64((prev.0 as i64, prev.1 as i64), (next.0 as i64, next.1 as i64), (cur.0 as i64, cur.1 as i64))
            {
                ring.remove(i);
                changed = true;
                break;
            }
        }
    }
}

fn has_self_intersection(ring: &[(i32, i32)]) -> bool {
    let n = ring.len();
    for i in 0..n {
        let a = (ring[i].0 as i64, ring[i].1 as i64);
        let b = (ring[(i + 1) % n].0 as i64, ring[(i + 1) % n].1 as i64);
        for j in (i + 1)..n {
            if j == i || j == (i + 1) % n || (j + 1) % n == i {
                continue;
            }
            let c = (ring[j].0 as i64, ring[j].1 as i64);
            let d = (ring[(j + 1) % n].0 as i64, ring[(j + 1) % n].1 as i64);
            if segments_intersect_closed_i64(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn rotate_min_first(ring: &mut [(i32, i32)]) {
    if let Some((min_idx, _)) = ring.iter().enumerate().min_by_key(|&(_, p)| *p) {
        ring.rotate_left(min_idx);
    }
}

fn ear_clip_ccw(ring: &[(i32, i32)]) -> Option<Vec<Vec<(i32, i32)>>> {
    let mut rem: Vec<(i32, i32)> = ring.to_vec();
    let mut tris = Vec::with_capacity(rem.len().saturating_sub(2));
    let mut guard = rem.len().saturating_mul(rem.len()).saturating_add(16);
    while rem.len() > 3 && guard > 0 {
        guard -= 1;
        let n = rem.len();
        let mut clipped = false;
        for i in 0..n {
            let a = rem[(i + n - 1) % n];
            let b = rem[i];
            let c = rem[(i + 1) % n];
            if orient2d_i32(a, b, c) <= 0 {
                continue;
            }
            let inside = rem.iter().enumerate().any(|(k, &p)| {
                k != (i + n - 1) % n
                    && k != i
                    && k != (i + 1) % n
                    && orient2d_i32(a, b, p) >= 0
                    && orient2d_i32(b, c, p) >= 0
                    && orient2d_i32(c, a, p) >= 0
            });
            if !inside {
                tris.push(vec![a, b, c]);
                rem.remove(i);
                clipped = true;
                break;
            }
        }
        if !clipped {
            return None;
        }
    }
    if rem.len() == 3 && signed_twice_area(&rem) > 0 {
        tris.push(rem);
        Some(tris)
    } else {
        None
    }
}

/// Convenience helper returning `QPoint` `(x, y, 0)` from a quantized 2D coordinate.
#[allow(dead_code)]
pub(crate) const fn to_qpoint(p: (i32, i32)) -> QPoint {
    QPoint::new(p.0, p.1, 0)
}
