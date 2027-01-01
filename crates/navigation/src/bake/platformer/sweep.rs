//! Independent exact swept vertical capsule collision over quantized platformer solids and
//! one-way surface segments, backed by a steppable deterministic 2D flat BVH.
//!
//! No physics dependency is used. All geometry operates in quantizer-origin-relative `f64`
//! coordinates so levels far from `(0, 0)` keep full precision.

use crate::bake::platformer::settings::{NormalizedPlatform2D, NormalizedSolid};
use crate::bake::platformer::sweep_math::{
    LocalHit, best_separation_normal_convex, capsule_line_vs_convex_overlap_range, capsule_line_vs_segment_overlap_range,
    capsule_overlaps_convex, closest_point_on_convex_to_spine, is_own_supporting_poly, line_segment_in_convex_range,
    point_strictly_in_convex_ccw, segment_capsule_dist_sq, segments_match_approx, sweep_capsule_vs_segment,
};
use crate::bake::platformer::types::PlatformInputError;
use crate::bake::types::BakeError;

/// Cosine of `PI / 4` matching `ONE_WAY_ALLOWED_ANGLE` in `crates/physics2d/src/events.rs`.
pub const ONE_WAY_ALLOWED_COS: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// Leaf capacity for the flat 2D sweep BVH.
const BVH_LEAF_SIZE: usize = 4;

/// Maximum stack depth for iterative BVH traversal.
const MAX_TRAVERSAL_STACK: usize = 64;

/// Identifier distinguishing a solid primitive from a one-way surface primitive in [`SweepWorld`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SweepPrimId {
    /// Solid convex polygon or zero-thickness segment (`NormalizedPlatform2D::solids[index]`).
    Solid(u32),
    /// One-way surface segment (`NormalizedPlatform2D::surfaces[index]`).
    OneWay(u32),
}

/// Optional ignore filter passed to swept capsule queries.
#[derive(Clone, Copy, Debug, Default)]
pub struct SweepIgnore {
    /// Exact surface segment `(a, b)` ignored while separating from takeoff support.
    pub takeoff_segment: Option<((f64, f64), (f64, f64))>,
    /// Source ID of the takeoff collider (only used for its own coplanar surface edge).
    pub takeoff_source_id: Option<u64>,
    /// Source ID completely excluded for the duration of a `DropThrough` replay.
    pub exclude_source_id: Option<u64>,
}

/// Exact contact returned by a swept vertical capsule query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SweepHit {
    /// Normalized time of impact along `desired` in `[0.0, 1.0]`.
    pub toi: f64,
    /// Unit outward normal pointing from the obstacle toward the capsule.
    pub normal: (f64, f64),
    /// Closest contact witness on the obstacle surface.
    pub witness: (f64, f64),
    /// Primitive that was hit.
    pub prim: SweepPrimId,
    /// Stable source/support ID of the obstacle or one-way surface.
    pub source_id: u64,
    /// True when the hit was already overlapping at `toi = 0`.
    pub penetrating: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Aabb2F {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl Aabb2F {
    pub(crate) const fn new(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Self {
        Self { min_x, min_y, max_x, max_y }
    }

    fn union(self, o: Self) -> Self {
        Self {
            min_x: self.min_x.min(o.min_x),
            min_y: self.min_y.min(o.min_y),
            max_x: self.max_x.max(o.max_x),
            max_y: self.max_y.max(o.max_y),
        }
    }

    fn intersects(self, o: Self) -> bool {
        self.min_x <= o.max_x && self.max_x >= o.min_x && self.min_y <= o.max_y && self.max_y >= o.min_y
    }

    fn center(self) -> (f64, f64) {
        (f64::midpoint(self.min_x, self.max_x), f64::midpoint(self.min_y, self.max_y))
    }

    fn width(self) -> f64 {
        self.max_x - self.min_x
    }

    fn height(self) -> f64 {
        self.max_y - self.min_y
    }
}

#[derive(Clone, Debug)]
enum PrimGeom {
    Segment { a: (f64, f64), b: (f64, f64), one_way_up: Option<(f64, f64)>, source_id: u64 },
    Convex { verts: Box<[(f64, f64)]>, source_id: u64 },
}

#[derive(Clone, Debug)]
struct PrimEntry {
    id: SweepPrimId,
    bounds: Aabb2F,
    geom: PrimGeom,
}

#[derive(Clone, Copy, Debug)]
struct BvhNode2 {
    bounds: Aabb2F,
    /// Leaf: start index into `order`; internal: left child index (`right = left + 1`).
    left_or_start: u32,
    /// `0` for internal nodes; otherwise leaf primitive count.
    count: u32,
}

impl BvhNode2 {
    const fn is_leaf(self) -> bool {
        self.count > 0
    }
}

struct BuildFrame {
    start: usize,
    end: usize,
    slot: usize,
    depth: usize,
}

/// Immutable origin-relative swept capsule scene with a deterministic flat 2D BVH.
#[derive(Clone, Debug)]
pub struct SweepWorld {
    prims: Box<[PrimEntry]>,
    order: Box<[u32]>,
    nodes: Box<[BvhNode2]>,
    pub radius: f64,
    pub height: f64,
    pub half_height: f64,
    pub spine: f64,
    pub skin: f64,
    pub length_unit: f64,
    /// Side of one grid cell in world units.
    quantum: f64,
}

/// Steppable builder producing a [`SweepWorld`] one BVH node per call to [`Self::step_one`].
pub struct SweepBuildJob {
    prims: Vec<PrimEntry>,
    order: Vec<u32>,
    nodes: Vec<BvhNode2>,
    stack: Vec<BuildFrame>,
    max_nodes: usize,
    radius: f64,
    height: f64,
    half_height: f64,
    spine: f64,
    skin: f64,
    length_unit: f64,
    quantum: f64,
    done_nodes: u64,
    estimated_total: u64,
}

impl SweepBuildJob {
    /// Prepare primitives from `norm` without building the BVH tree yet.
    pub fn new(norm: &NormalizedPlatform2D) -> Result<Self, BakeError> {
        let inv = 1.0 / f64::from(norm.quantizer().quanta_per_unit());
        let to_local = |p: (i32, i32)| (f64::from(p.0) * inv, f64::from(p.1) * inv);

        let settings = norm.settings();
        let profile = settings.to_profile();
        let radius = f64::from(profile.radius);
        let height = f64::from(profile.height);
        let half_height = (height - 2.0 * radius).max(0.0) * 0.5;
        let spine = half_height * 2.0;
        let skin = f64::from(profile.skin);
        let length_unit = f64::from(settings.length_unit());
        let max_nodes = norm.limits().max_sweep_nodes;

        let mut prims = Vec::with_capacity(norm.solids().len() + norm.surfaces().len());
        for (idx, solid) in norm.solids().iter().enumerate() {
            let entry = match solid {
                NormalizedSolid::Segment { a, b, source_id, .. } => {
                    let pa = to_local(*a);
                    let pb = to_local(*b);
                    let bounds = Aabb2F::new(pa.0.min(pb.0), pa.1.min(pb.1), pa.0.max(pb.0), pa.1.max(pb.1));
                    PrimEntry {
                        id: SweepPrimId::Solid(idx as u32),
                        bounds,
                        geom: PrimGeom::Segment { a: pa, b: pb, one_way_up: None, source_id: *source_id },
                    }
                }
                NormalizedSolid::Convex { vertices, source_id, .. } => {
                    let verts: Box<[(f64, f64)]> = vertices.iter().map(|&p| to_local(p)).collect();
                    let mut bounds = Aabb2F::new(verts[0].0, verts[0].1, verts[0].0, verts[0].1);
                    for &(x, y) in &verts[1..] {
                        bounds = bounds.union(Aabb2F::new(x, y, x, y));
                    }
                    PrimEntry { id: SweepPrimId::Solid(idx as u32), bounds, geom: PrimGeom::Convex { verts, source_id: *source_id } }
                }
            };
            prims.push(entry);
        }

        for (idx, surf) in norm.surfaces().iter().enumerate() {
            if !surf.one_way {
                continue;
            }
            let pa = to_local(surf.a);
            let pb = to_local(surf.b);
            let local_up = (f64::from(f32::from_bits(surf.local_up_bits[0])), f64::from(f32::from_bits(surf.local_up_bits[1])));
            let bounds = Aabb2F::new(pa.0.min(pb.0), pa.1.min(pb.1), pa.0.max(pb.0), pa.1.max(pb.1));
            prims.push(PrimEntry {
                id: SweepPrimId::OneWay(idx as u32),
                bounds,
                geom: PrimGeom::Segment { a: pa, b: pb, one_way_up: Some(local_up), source_id: surf.source_id },
            });
        }

        let count = prims.len();
        if count == 0 {
            return Ok(Self {
                prims,
                order: Vec::new(),
                nodes: Vec::new(),
                stack: Vec::new(),
                max_nodes,
                radius,
                height,
                half_height,
                spine,
                skin,
                length_unit,
                quantum: inv,
                done_nodes: 0,
                estimated_total: 0,
            });
        }

        let order: Vec<u32> = (0..count).map(|i| i as u32).collect();
        let nodes = vec![BvhNode2 { bounds: prims[0].bounds, left_or_start: 0, count: 0 }];
        let stack = vec![BuildFrame { start: 0, end: count, slot: 0, depth: 1 }];
        let estimated_total = ((count / BVH_LEAF_SIZE) * 2 + 1) as u64;

        Ok(Self {
            prims,
            order,
            nodes,
            stack,
            max_nodes,
            radius,
            height,
            half_height,
            spine,
            skin,
            length_unit,
            quantum: inv,
            done_nodes: 0,
            estimated_total,
        })
    }

    /// Nodes finalized so far.
    pub const fn done_nodes(&self) -> u64 {
        self.done_nodes
    }

    /// Estimated total BVH nodes.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch heap footprint in bytes.
    pub fn memory_bytes_estimate(&self) -> u64 {
        let prim_bytes = self.prims.len() * std::mem::size_of::<PrimEntry>();
        let order_bytes = self.order.capacity() * 4;
        let node_bytes = self.nodes.capacity() * std::mem::size_of::<BvhNode2>();
        let stack_bytes = self.stack.capacity() * std::mem::size_of::<BuildFrame>();
        (prim_bytes + order_bytes + node_bytes + stack_bytes) as u64
    }

    /// Build one BVH node. Returns `Ok(true)` when finished.
    pub fn step_one(&mut self) -> Result<bool, BakeError> {
        let Some(frame) = self.stack.pop() else {
            return Ok(true);
        };
        let mut bounds = self.prims[self.order[frame.start] as usize].bounds;
        for &idx in &self.order[(frame.start + 1)..frame.end] {
            bounds = bounds.union(self.prims[idx as usize].bounds);
        }
        let len = frame.end - frame.start;
        if len <= BVH_LEAF_SIZE || frame.depth >= MAX_TRAVERSAL_STACK - 1 {
            self.nodes[frame.slot] = BvhNode2 { bounds, left_or_start: frame.start as u32, count: len as u32 };
            self.done_nodes = self.done_nodes.saturating_add(1);
            return Ok(self.stack.is_empty());
        }
        let axis_x = bounds.width() >= bounds.height();
        let slice = &mut self.order[frame.start..frame.end];
        slice.sort_unstable_by(|&a, &b| {
            let ca = self.prims[a as usize].bounds.center();
            let cb = self.prims[b as usize].bounds.center();
            let ord = if axis_x { ca.0.total_cmp(&cb.0) } else { ca.1.total_cmp(&cb.1) };
            ord.then_with(|| a.cmp(&b))
        });
        let mid = frame.start + len / 2;
        if self.nodes.len() + 2 > self.max_nodes {
            return Err(PlatformInputError::LimitExceeded {
                what: "sweep_bvh_nodes",
                value: (self.nodes.len() + 2) as u64,
                limit: self.max_nodes as u64,
            }
            .into());
        }
        let left_slot = self.nodes.len();
        self.nodes.push(BvhNode2 { bounds, left_or_start: 0, count: 0 });
        self.nodes.push(BvhNode2 { bounds, left_or_start: 0, count: 0 });
        self.nodes[frame.slot] = BvhNode2 { bounds, left_or_start: left_slot as u32, count: 0 };
        self.stack.push(BuildFrame { start: mid, end: frame.end, slot: left_slot + 1, depth: frame.depth + 1 });
        self.stack.push(BuildFrame { start: frame.start, end: mid, slot: left_slot, depth: frame.depth + 1 });
        self.done_nodes = self.done_nodes.saturating_add(1);
        Ok(false)
    }

    /// Consume the completed builder into an immutable [`SweepWorld`].
    pub fn finish(self) -> SweepWorld {
        SweepWorld {
            prims: self.prims.into_boxed_slice(),
            order: self.order.into_boxed_slice(),
            nodes: self.nodes.into_boxed_slice(),
            radius: self.radius,
            height: self.height,
            half_height: self.half_height,
            spine: self.spine,
            skin: self.skin,
            length_unit: self.length_unit,
            quantum: self.quantum,
        }
    }
}

impl SweepWorld {
    /// Synchronously build a [`SweepWorld`] from `norm` (used by tests and standalone helpers).
    pub fn build_blocking(norm: &NormalizedPlatform2D) -> Result<Self, BakeError> {
        let mut job = SweepBuildJob::new(norm)?;
        while !job.step_one()? {}
        Ok(job.finish())
    }

    /// Swept effective capsule radius `radius + skin`.
    #[inline]
    pub fn eff_radius(&self) -> f64 {
        self.radius + self.skin
    }

    /// Query all solid primitives whose AABB intersects `query_bounds` (iterative BVH walk).
    pub(crate) fn query_solid_indices(&self, query_bounds: Aabb2F, out: &mut Vec<usize>) {
        out.clear();
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = [0u32; MAX_TRAVERSAL_STACK];
        let mut sp = 1usize;
        stack[0] = 0;
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if !node.bounds.intersects(query_bounds) {
                continue;
            }
            if node.is_leaf() {
                let start = node.left_or_start as usize;
                let end = start + node.count as usize;
                for &idx in &self.order[start..end] {
                    let i = idx as usize;
                    if matches!(self.prims[i].id, SweepPrimId::Solid(_)) && self.prims[i].bounds.intersects(query_bounds) {
                        out.push(i);
                    }
                }
            } else if sp + 2 <= MAX_TRAVERSAL_STACK {
                stack[sp] = node.left_or_start + 1;
                stack[sp + 1] = node.left_or_start;
                sp += 2;
            }
        }
    }

    /// Sweep a vertical capsule whose bottom-sphere center starts at `p0` by `desired`.
    ///
    /// Uses `r_eff = radius + skin`, matching `CharacterController2D`'s `target_distance = offset`.
    pub fn sweep_capsule(&self, p0: (f64, f64), desired: (f64, f64), ignore: SweepIgnore) -> Option<SweepHit> {
        self.cast_capsule(p0, desired, ignore, (p0, desired))
    }

    /// Ground contact below `p`, as `detect_grounded` in `crates/physics2d/src/character_move.rs` sees
    /// it after the move `desired` that began at `start`. A falling character that only grazes a
    /// corner is grounded too, and the character system then clears its fall speed.
    ///
    /// The result's `toi` is relative to [`Self::ground_probe_len`].
    pub fn ground_below(
        &self,
        p: (f64, f64),
        start: (f64, f64),
        desired: (f64, f64),
        cos_max_slope: f64,
        ignore: SweepIgnore,
    ) -> Option<SweepHit> {
        self.cast_capsule(p, (0.0, -self.ground_probe_len()), ignore, (start, desired)).filter(|hit| hit.normal.1 >= cos_max_slope - 1.0e-3)
    }

    /// How far rounding to the grid can move the end of a walkable interval.
    pub fn grid_slack(&self) -> f64 {
        1.5 * self.quantum
    }

    /// Length of the ground probe, a little longer than the controller's `offset + 0.02` length units,
    /// so that a contact at the limit of `f32` precision counts as ground here.
    pub fn ground_probe_len(&self) -> f64 {
        self.skin + 0.021 * self.length_unit
    }

    /// Casts along `desired`; `one_way` is the start and the movement that decide about one-way surfaces.
    fn cast_capsule(
        &self,
        p0: (f64, f64),
        desired: (f64, f64),
        ignore: SweepIgnore,
        one_way: ((f64, f64), (f64, f64)),
    ) -> Option<SweepHit> {
        if self.nodes.is_empty() {
            return None;
        }
        let r_eff = self.eff_radius();
        let pad = r_eff + 1.0e-6;
        let x_min = p0.0.min(p0.0 + desired.0) - pad;
        let x_max = p0.0.max(p0.0 + desired.0) + pad;
        let y_min = p0.1.min(p0.1 + desired.1) - pad;
        let y_max = (p0.1 + self.spine).max(p0.1 + desired.1 + self.spine) + pad;
        let query = Aabb2F::new(x_min, y_min, x_max, y_max);

        let mut best: Option<SweepHit> = None;
        let mut stack = [0u32; MAX_TRAVERSAL_STACK];
        let mut sp = 1usize;
        stack[0] = 0;

        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if !node.bounds.intersects(query) {
                continue;
            }
            if node.is_leaf() {
                let start = node.left_or_start as usize;
                let end = start + node.count as usize;
                for &idx in &self.order[start..end] {
                    let entry = &self.prims[idx as usize];
                    if !entry.bounds.intersects(query) {
                        continue;
                    }
                    if let Some(hit) = self.test_prim(entry, p0, desired, r_eff, ignore, one_way) {
                        let replace = match best {
                            None => true,
                            Some(cur) => {
                                if hit.toi + 1.0e-12 < cur.toi {
                                    true
                                } else if (hit.toi - cur.toi).abs() <= 1.0e-12 {
                                    let hd = hit.normal.0 * desired.0 + hit.normal.1 * desired.1;
                                    let cd = cur.normal.0 * desired.0 + cur.normal.1 * desired.1;
                                    if hd + 1.0e-12 < cd {
                                        true
                                    } else if (hd - cd).abs() <= 1.0e-12 {
                                        hit.prim < cur.prim
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            }
                        };
                        if replace {
                            best = Some(hit);
                        }
                    }
                }
            } else if sp + 2 <= MAX_TRAVERSAL_STACK {
                stack[sp] = node.left_or_start + 1;
                stack[sp + 1] = node.left_or_start;
                sp += 2;
            }
        }
        best
    }

    /// Check whether a capsule with bottom-sphere center `p0` strictly overlaps any solid
    /// (excluding `ignore_source_id` when specified). Used for standing and head clearance.
    pub fn capsule_overlaps_solid(&self, p0: (f64, f64), r_eff: f64, ignore_source_id: Option<u64>) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let pad = r_eff + 1.0e-6;
        let query = Aabb2F::new(p0.0 - pad, p0.1 - pad, p0.0 + pad, p0.1 + self.spine + pad);
        let mut stack = [0u32; MAX_TRAVERSAL_STACK];
        let mut sp = 1usize;
        stack[0] = 0;
        while sp > 0 {
            sp -= 1;
            let node = self.nodes[stack[sp] as usize];
            if !node.bounds.intersects(query) {
                continue;
            }
            if node.is_leaf() {
                let start = node.left_or_start as usize;
                let end = start + node.count as usize;
                for &idx in &self.order[start..end] {
                    let entry = &self.prims[idx as usize];
                    if !matches!(entry.id, SweepPrimId::Solid(_)) || !entry.bounds.intersects(query) {
                        continue;
                    }
                    match &entry.geom {
                        PrimGeom::Segment { a, b, source_id, .. } => {
                            if ignore_source_id == Some(*source_id) {
                                continue;
                            }
                            if segment_capsule_dist_sq(p0, self.spine, *a, *b) < (r_eff - 1.0e-9).max(0.0).powi(2) {
                                return true;
                            }
                        }
                        PrimGeom::Convex { verts, source_id } => {
                            if ignore_source_id == Some(*source_id) {
                                continue;
                            }
                            if capsule_overlaps_convex(p0, self.spine, r_eff - 1.0e-9, verts) {
                                return true;
                            }
                        }
                    }
                }
            } else if sp + 2 <= MAX_TRAVERSAL_STACK {
                stack[sp] = node.left_or_start + 1;
                stack[sp + 1] = node.left_or_start;
                sp += 2;
            }
        }
        false
    }

    /// Check whether a capsule still overlaps or sits within `skin` of the exact takeoff segment.
    pub fn near_takeoff_segment(&self, p0: (f64, f64), seg: ((f64, f64), (f64, f64))) -> bool {
        let thresh = self.eff_radius() + 1.0e-5;
        segment_capsule_dist_sq(p0, self.spine, seg.0, seg.1) <= thresh * thresh
    }

    /// Collect all solid primitives overlapping the box `query` into `out` as raw geometry views
    /// for exact analytical interval carving.
    pub(crate) fn collect_solid_clips(&self, query: Aabb2F, out: &mut Vec<usize>) {
        self.query_solid_indices(query, out);
    }

    /// Test whether a single solid entry (by index returned from `query_solid_indices`) has
    /// source ID `id`.
    pub fn solid_source_id(&self, idx: usize) -> Option<u64> {
        match &self.prims.get(idx)?.geom {
            PrimGeom::Segment { source_id, .. } | PrimGeom::Convex { source_id, .. } => Some(*source_id),
        }
    }

    /// Find the interval `u in [0, 1]` where a standing capsule moving linearly along surface
    /// foot line `foot_a -> foot_b` (lifted by `lift_y` to bottom-sphere center) penetrates solid `idx`.
    ///
    /// Returns `None` if no penetration occurs.
    pub fn standing_block_interval(
        &self,
        idx: usize,
        foot_a: (f64, f64),
        foot_b: (f64, f64),
        source_seg: ((f64, f64), (f64, f64)),
        lift_y: f64,
        r_eff: f64,
    ) -> Option<(f64, f64)> {
        let entry = self.prims.get(idx)?;
        if !matches!(entry.id, SweepPrimId::Solid(_)) {
            return None;
        }
        let p0 = (foot_a.0, foot_a.1 + lift_y);
        let p1 = (foot_b.0, foot_b.1 + lift_y);
        let eps = 1.0e-9;
        let r_strict = (r_eff - eps).max(0.0);
        match &entry.geom {
            PrimGeom::Segment { a, b, .. } => {
                // Skip the surface's own exact edge segment even when bounds clipped foot_a..foot_b.
                if segments_match_approx(*a, *b, source_seg.0, source_seg.1) {
                    return None;
                }
                capsule_line_vs_segment_overlap_range(p0, p1, self.spine, r_strict, *a, *b)
            }
            PrimGeom::Convex { verts, .. } => {
                if is_own_supporting_poly(verts, source_seg.0, source_seg.1) {
                    return None;
                }
                capsule_line_vs_convex_overlap_range(p0, p1, self.spine, r_strict, verts)
            }
        }
    }

    /// Test whether a foot point `(x, y)` lies strictly inside a solid polygon other than
    /// `surface_source_id` (detecting buried candidate surfaces).
    pub fn foot_point_buried(&self, pt: (f64, f64), surface_source_id: u64, idx: usize) -> bool {
        let Some(entry) = self.prims.get(idx) else {
            return false;
        };
        let PrimGeom::Convex { verts, source_id } = &entry.geom else {
            return false;
        };
        if *source_id == surface_source_id {
            return false;
        }
        point_strictly_in_convex_ccw(pt, verts, 1.0e-9)
    }

    /// Return the exact `[u0, u1]` range along `foot_a -> foot_b` that lies strictly inside
    /// solid polygon `idx` (excluding `surface_source_id`).
    pub fn buried_interval(&self, idx: usize, foot_a: (f64, f64), foot_b: (f64, f64)) -> Option<(f64, f64)> {
        let entry = self.prims.get(idx)?;
        let PrimGeom::Convex { verts, .. } = &entry.geom else {
            return None;
        };
        line_segment_in_convex_range(foot_a, foot_b, verts, 1.0e-9)
    }

    /// Return whether point `p` is supported by solid/one-way primitives at rest (used by callers/tests).
    pub fn capsule_headroom_clear(&self, foot: (f64, f64), normal_y: f64, ignore_source_id: Option<u64>) -> bool {
        // The ends of a walkable interval are rounded to the grid, which can put a foot on a slope up
        // to one and a half cells below the real surface. The slope itself is not an obstacle then.
        let rounding = if normal_y < 1.0 - 1.0e-9 { self.grid_slack() } else { 0.0 };
        let lift_y = (self.radius + self.skin) / normal_y.max(1.0e-6) + rounding;
        let p0 = (foot.0, foot.1 + lift_y);
        !self.capsule_overlaps_solid(p0, self.eff_radius(), ignore_source_id)
    }

    fn test_prim(
        &self,
        entry: &PrimEntry,
        p0: (f64, f64),
        d: (f64, f64),
        r_eff: f64,
        ignore: SweepIgnore,
        one_way: ((f64, f64), (f64, f64)),
    ) -> Option<SweepHit> {
        match &entry.geom {
            PrimGeom::Segment { a, b, one_way_up, source_id } => {
                if ignore.exclude_source_id == Some(*source_id) {
                    return None;
                }
                if let Some(seg) = ignore.takeoff_segment
                    && ignore.takeoff_source_id == Some(*source_id)
                    && segments_match_approx(*a, *b, seg.0, seg.1)
                {
                    return None;
                }
                let hit = sweep_capsule_vs_segment(p0, self.spine, d, r_eff, *a, *b)?;
                if let Some(plat_up) = *one_way_up
                    && !one_way_blocks(
                        plat_up,
                        one_way.0,
                        self.half_height,
                        self.radius,
                        self.skin,
                        self.length_unit,
                        one_way.1,
                        hit.normal,
                        hit.witness,
                    )
                {
                    return None;
                }
                Some(SweepHit {
                    toi: hit.toi,
                    normal: hit.normal,
                    witness: hit.witness,
                    prim: entry.id,
                    source_id: *source_id,
                    penetrating: hit.penetrating,
                })
            }
            PrimGeom::Convex { verts, source_id } => {
                if ignore.exclude_source_id == Some(*source_id) {
                    return None;
                }
                // Initial interior overlap check at `t = 0`.
                let mut best = if capsule_overlaps_convex(p0, self.spine, r_eff - 1.0e-9, verts) {
                    let n = best_separation_normal_convex(p0, self.spine, verts);
                    let w = closest_point_on_convex_to_spine(p0, self.spine, verts);
                    // Only report initial contact if not explicitly separating from the takeoff support face.
                    let skip_takeoff = ignore.takeoff_source_id == Some(*source_id)
                        && ignore.takeoff_segment.is_some_and(|seg| {
                            let dx = seg.1.0 - seg.0.0;
                            let dy = seg.1.1 - seg.0.1;
                            let len = libm::sqrt(dx * dx + dy * dy);
                            if len <= 1.0e-9 {
                                false
                            } else {
                                let sn = (-dy / len, dx / len);
                                (n.0 * sn.0 + n.1 * sn.1) > 0.9 && (d.0 * sn.0 + d.1 * sn.1) > 0.0
                            }
                        });
                    if skip_takeoff { None } else { Some(LocalHit { toi: 0.0, normal: n, witness: w, penetrating: true }) }
                } else {
                    None
                };

                if best.is_none() {
                    let n = verts.len();
                    for i in 0..n {
                        let a = verts[i];
                        let b = verts[(i + 1) % n];
                        if let Some(seg) = ignore.takeoff_segment
                            && ignore.takeoff_source_id == Some(*source_id)
                            && segments_match_approx(a, b, seg.0, seg.1)
                        {
                            continue;
                        }
                        if let Some(h) = sweep_capsule_vs_segment(p0, self.spine, d, r_eff, a, b) {
                            let take = match best {
                                None => true,
                                Some(cur) => h.toi + 1.0e-12 < cur.toi,
                            };
                            if take {
                                best = Some(h);
                            }
                        }
                    }
                }

                best.map(|h| SweepHit {
                    toi: h.toi,
                    normal: h.normal,
                    witness: h.witness,
                    prim: entry.id,
                    source_id: *source_id,
                    penetrating: h.penetrating,
                })
            }
        }
    }
}

/// Exact replica of `one_way_blocks_hit` from `crates/physics2d/src/character_move.rs:61-73`.
pub fn one_way_blocks(
    plat_up: (f64, f64),
    p0: (f64, f64),
    half_height: f64,
    radius: f64,
    skin: f64,
    length_unit: f64,
    desired: (f64, f64),
    hit_normal: (f64, f64),
    witness: (f64, f64),
) -> bool {
    let desired_dot = desired.0 * plat_up.0 + desired.1 * plat_up.1;
    if desired_dot > 1.0e-4 * length_unit {
        return false;
    }
    let normal_dot = hit_normal.0 * plat_up.0 + hit_normal.1 * plat_up.1;
    if normal_dot < ONE_WAY_ALLOWED_COS {
        return false;
    }
    let sign = if plat_up.1 >= 0.0 { 1.0 } else { -1.0 };
    let start_center = (p0.0, p0.1 + half_height);
    let feet = (start_center.0 - plat_up.0 * radius, start_center.1 - half_height * sign - plat_up.1 * radius);
    let tol = 0.05 * length_unit + skin;
    let feet_dot = feet.0 * plat_up.0 + feet.1 * plat_up.1;
    let witness_dot = witness.0 * plat_up.0 + witness.1 * plat_up.1;
    feet_dot >= witness_dot - tol
}
