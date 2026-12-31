//! Steppable validation, quantization, winding normalization, self-intersection detection,
//! hole/outer/walkable nesting checks and canonical sorting for top-down 2D inputs.

use efeengine_core::math::Vec2;
use efeengine_platform::time::Instant;

use crate::bake::input::{Aabb2Q, NormalizedLink, NormalizedPolygon, NormalizedRing, NormalizedTopDown, NormalizedZone, TopDownInput};
use crate::bake::topdown::rings::{
    PointInRing, check_pair_self_intersection, cmp_poly, cmp_zone, normalize_link, point_in_ring_i32, ring_edge, union_aabb2q,
    validate_area,
};
use crate::bake::types::{BakeError, BakeLimits, RingKind, TopDownBakeConfig, TopDownInputError, TopDownSettingsQ};
use crate::geometry::predicates::{orient2d_i32, segments_intersect_closed_i64};
use crate::units::Quantizer;

#[derive(Clone, Copy, Debug)]
struct SweepEdge {
    min_x: i32,
    max_x: i32,
    edge_idx: usize,
}

#[derive(Clone, Copy, Debug)]
enum ParentKind {
    Walkable,
    Obstacle,
    Zone,
}

impl ParentKind {
    const fn outer_ring_kind(self) -> RingKind {
        match self {
            Self::Walkable => RingKind::WalkableOuter,
            Self::Obstacle => RingKind::ObstacleOuter,
            Self::Zone => RingKind::ZoneOuter,
        }
    }

    const fn hole_ring_kind(self) -> RingKind {
        match self {
            Self::Walkable => RingKind::WalkableHole,
            Self::Obstacle => RingKind::ObstacleHole,
            Self::Zone => RingKind::ZoneHole,
        }
    }
}

struct PendingRing {
    parent_kind: ParentKind,
    parent_index: usize,
    is_hole: bool,
    ring: NormalizedRing,
    edges: Vec<SweepEdge>,
    i: usize,
    j: usize,
}

struct PendingPoly {
    parent_kind: ParentKind,
    orig_index: usize,
    area: u8,
    priority: i32,
    source_id: u64,
    outer: NormalizedRing,
    holes: Vec<NormalizedRing>,
}

enum NormPhase {
    QuantizeRings {
        section: u8, // 0 = walkable, 1 = obstacles, 2 = zones
        poly_idx: usize,
        hole_idx: Option<usize>,
    },
    CheckSelfIntersections {
        ring_cursor: usize,
    },
    CheckPolygonHoles {
        poly_idx: usize,
        hole_a: usize,
        hole_b: Option<usize>,
        edge_a: usize,
        edge_b: usize,
    },
    CheckWalkableDisjoint {
        a: usize,
        b: usize,
        mode: u8, // 0 = outer vs outer, 1 = outer_a vs hole_b, 2 = hole_a vs outer_b
        sub_ring: usize,
        edge_a: usize,
        edge_b: usize,
    },
    NormalizeLinks {
        idx: usize,
    },
    Canonicalize,
    Done,
}

/// Steppable top-down input validator and normalizer.
pub struct NormalizeTopDownJob {
    input: TopDownInput,
    quantizer: Quantizer,
    settings: TopDownSettingsQ,
    limits: BakeLimits,
    total_rings_seen: usize,
    total_points_seen: usize,
    polys: Vec<PendingPoly>,
    pending_rings: Vec<PendingRing>,
    walkable_count: usize,
    links: Vec<NormalizedLink>,
    seen_link_ids: Vec<u64>,
    phase: NormPhase,
    work_done: u64,
    estimated_total: u64,
}

impl NormalizeTopDownJob {
    /// Start validating and normalizing `input` according to `quantizer`, `top_down` and `limits`.
    pub fn new(input: TopDownInput, quantizer: Quantizer, top_down: TopDownBakeConfig, limits: BakeLimits) -> Result<Self, BakeError> {
        limits.validate()?;
        let _ = Quantizer::new(quantizer.origin(), quantizer.quanta_per_unit())?;
        let settings = TopDownSettingsQ::from_config(top_down, quantizer)?;
        if input.walkable.is_empty() {
            return Err(TopDownInputError::EmptyWalkable.into());
        }
        let walkable_count = input.walkable.len();
        let raw_rings = walkable_count
            .saturating_add(input.obstacles.len())
            .saturating_add(input.zones.len())
            .saturating_add(input.walkable.iter().map(|p| p.holes.len()).sum::<usize>())
            .saturating_add(input.obstacles.iter().map(|p| p.holes.len()).sum::<usize>())
            .saturating_add(input.zones.iter().map(|z| z.holes.len()).sum::<usize>());
        if raw_rings > limits.max_input_rings {
            return Err(BakeError::Limit { what: "input_rings", value: raw_rings as u64, limit: limits.max_input_rings as u64 });
        }
        let poly_cap = walkable_count + input.obstacles.len() + input.zones.len();
        let estimated_total = (raw_rings as u64).saturating_mul(3).saturating_add(input.links.len() as u64).max(1);
        Ok(Self {
            input,
            quantizer,
            settings,
            limits,
            total_rings_seen: 0,
            total_points_seen: 0,
            polys: Vec::with_capacity(poly_cap),
            pending_rings: Vec::with_capacity(raw_rings),
            walkable_count,
            links: Vec::new(),
            seen_link_ids: Vec::new(),
            phase: NormPhase::QuantizeRings { section: 0, poly_idx: 0, hole_idx: None },
            work_done: 0,
            estimated_total,
        })
    }

    /// Work units executed so far.
    pub const fn work_done(&self) -> u64 {
        self.work_done
    }

    /// Rough total work estimate for progress reporting.
    pub const fn estimated_total(&self) -> u64 {
        self.estimated_total
    }

    /// Approximate scratch bytes currently held.
    pub fn memory_bytes_estimate(&self) -> u64 {
        (self.total_points_seen as u64) * 24
    }

    /// Advance up to `max_work` units or until `deadline`. Returns `Some(normalized)` when done.
    pub fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<NormalizedTopDown>, BakeError> {
        let mut spent = 0u64;
        while spent < max_work {
            if let Some(dl) = deadline
                && spent > 0
                && Instant::now() >= dl
            {
                break;
            }
            spent += 1;
            self.work_done += 1;
            if let Some(norm) = self.step_one()? {
                return Ok(Some(norm));
            }
        }
        Ok(None)
    }

    fn step_one(&mut self) -> Result<Option<NormalizedTopDown>, BakeError> {
        let phase = std::mem::replace(&mut self.phase, NormPhase::Done);
        match phase {
            NormPhase::QuantizeRings { section, poly_idx, hole_idx } => {
                self.phase = self.step_quantize_rings(section, poly_idx, hole_idx)?;
                Ok(None)
            }
            NormPhase::CheckSelfIntersections { ring_cursor } => {
                self.phase = self.step_self_intersections(ring_cursor)?;
                Ok(None)
            }
            NormPhase::CheckPolygonHoles { poly_idx, hole_a, hole_b, edge_a, edge_b } => {
                self.phase = self.step_polygon_holes(poly_idx, hole_a, hole_b, edge_a, edge_b)?;
                Ok(None)
            }
            NormPhase::CheckWalkableDisjoint { a, b, mode, sub_ring, edge_a, edge_b } => {
                self.phase = self.step_walkable_disjoint(a, b, mode, sub_ring, edge_a, edge_b)?;
                Ok(None)
            }
            NormPhase::NormalizeLinks { idx } => {
                self.phase = self.step_normalize_links(idx)?;
                Ok(None)
            }
            NormPhase::Canonicalize => {
                self.phase = NormPhase::Done;
                Ok(Some(self.finish_canonicalize()))
            }
            NormPhase::Done => Err(BakeError::InvalidConfig { reason: "normalize job already finished" }),
        }
    }

    fn step_quantize_rings(&mut self, section: u8, poly_idx: usize, hole_idx: Option<usize>) -> Result<NormPhase, BakeError> {
        let (parent_kind, count) = match section {
            0 => (ParentKind::Walkable, self.input.walkable.len()),
            1 => (ParentKind::Obstacle, self.input.obstacles.len()),
            2 => (ParentKind::Zone, self.input.zones.len()),
            _ => {
                self.input.walkable = Vec::new();
                self.input.obstacles = Vec::new();
                self.input.zones = Vec::new();
                return Ok(NormPhase::CheckSelfIntersections { ring_cursor: 0 });
            }
        };
        if poly_idx >= count {
            return Ok(NormPhase::QuantizeRings { section: section + 1, poly_idx: 0, hole_idx: None });
        }

        let (area, priority, source_id, hole_count) = match section {
            0 => {
                let p = &self.input.walkable[poly_idx];
                (p.area, 0, p.source_id, p.holes.len())
            }
            1 => {
                let p = &self.input.obstacles[poly_idx];
                (p.area, 0, p.source_id, p.holes.len())
            }
            _ => {
                let z = &self.input.zones[poly_idx];
                (z.area, z.priority, z.source_id, z.holes.len())
            }
        };

        if let Some(hi) = hole_idx {
            let raw_hole = match section {
                0 => self.input.walkable[poly_idx].holes[hi].clone(),
                1 => self.input.obstacles[poly_idx].holes[hi].clone(),
                _ => self.input.zones[poly_idx].holes[hi].clone(),
            };
            let ring = self.quantize_ring(&raw_hole, parent_kind.hole_ring_kind(), poly_idx)?;
            self.push_pending_ring(parent_kind, poly_idx, true, ring.clone());
            if let Some(last) = self.polys.last_mut() {
                last.holes.push(ring);
            }
            return Ok(if hi + 1 < hole_count {
                NormPhase::QuantizeRings { section, poly_idx, hole_idx: Some(hi + 1) }
            } else {
                NormPhase::QuantizeRings { section, poly_idx: poly_idx + 1, hole_idx: None }
            });
        }

        validate_area(area)?;
        let raw_outer = match section {
            0 => self.input.walkable[poly_idx].outer.clone(),
            1 => self.input.obstacles[poly_idx].outer.clone(),
            _ => self.input.zones[poly_idx].outer.clone(),
        };
        let ring = self.quantize_ring(&raw_outer, parent_kind.outer_ring_kind(), poly_idx)?;
        self.push_pending_ring(parent_kind, poly_idx, false, ring.clone());
        self.polys.push(PendingPoly {
            parent_kind,
            orig_index: poly_idx,
            area,
            priority,
            source_id,
            outer: ring,
            holes: Vec::with_capacity(hole_count),
        });
        Ok(if hole_count == 0 {
            NormPhase::QuantizeRings { section, poly_idx: poly_idx + 1, hole_idx: None }
        } else {
            NormPhase::QuantizeRings { section, poly_idx, hole_idx: Some(0) }
        })
    }

    fn step_self_intersections(&mut self, ring_cursor: usize) -> Result<NormPhase, BakeError> {
        if ring_cursor >= self.pending_rings.len() {
            self.pending_rings.clear();
            self.pending_rings.shrink_to_fit();
            return Ok(NormPhase::CheckPolygonHoles { poly_idx: 0, hole_a: 0, hole_b: None, edge_a: 0, edge_b: 0 });
        }
        let pr = &mut self.pending_rings[ring_cursor];
        let ring_kind = if pr.is_hole { pr.parent_kind.hole_ring_kind() } else { pr.parent_kind.outer_ring_kind() };
        let n = pr.ring.vertices.len();
        if pr.i >= n {
            if pr.ring.twice_area == 0 {
                return Err(TopDownInputError::TooFewVertices { ring_kind, ring_index: pr.parent_index, count: 2 }.into());
            }
            return Ok(NormPhase::CheckSelfIntersections { ring_cursor: ring_cursor + 1 });
        }
        if pr.j >= n {
            pr.i += 1;
            pr.j = pr.i + 1;
        } else {
            let ea = pr.edges[pr.i];
            let eb = pr.edges[pr.j];
            if eb.min_x > ea.max_x {
                pr.i += 1;
                pr.j = pr.i + 1;
            } else {
                check_pair_self_intersection(&pr.ring.vertices, ea.edge_idx, eb.edge_idx, ring_kind, pr.parent_index)?;
                pr.j += 1;
            }
        }
        Ok(NormPhase::CheckSelfIntersections { ring_cursor })
    }

    fn step_polygon_holes(
        &self,
        mut poly_idx: usize,
        hole_a: usize,
        hole_b: Option<usize>,
        mut edge_a: usize,
        mut edge_b: usize,
    ) -> Result<NormPhase, BakeError> {
        while poly_idx < self.polys.len() && self.polys[poly_idx].holes.is_empty() {
            poly_idx += 1;
        }
        if poly_idx >= self.polys.len() {
            return Ok(NormPhase::CheckWalkableDisjoint { a: 0, b: 1, mode: 0, sub_ring: 0, edge_a: 0, edge_b: 0 });
        }
        let poly = &self.polys[poly_idx];
        let pkind = poly.parent_kind.outer_ring_kind();
        let h_count = poly.holes.len();
        if hole_a >= h_count {
            return Ok(NormPhase::CheckPolygonHoles { poly_idx: poly_idx + 1, hole_a: 0, hole_b: None, edge_a: 0, edge_b: 0 });
        }
        if let Some(hb) = hole_b {
            if hb >= h_count {
                return Ok(NormPhase::CheckPolygonHoles { poly_idx, hole_a: hole_a + 1, hole_b: None, edge_a: 0, edge_b: 0 });
            }
            let ha_ring = &poly.holes[hole_a];
            let hb_ring = &poly.holes[hb];
            if !ha_ring.bounds.intersects_closed(hb_ring.bounds) {
                return Ok(NormPhase::CheckPolygonHoles { poly_idx, hole_a, hole_b: Some(hb + 1), edge_a: 0, edge_b: 0 });
            }
            if edge_a < ha_ring.vertices.len() {
                let (a0, a1) = ring_edge(&ha_ring.vertices, edge_a);
                let (b0, b1) = ring_edge(&hb_ring.vertices, edge_b);
                if segments_intersect_closed_i64(a0, a1, b0, b1) {
                    return Err(TopDownInputError::HolesIntersectOrTouch {
                        parent_kind: pkind,
                        parent_index: poly.orig_index,
                        hole_a,
                        hole_b: hb,
                    }
                    .into());
                }
                edge_b += 1;
                if edge_b >= hb_ring.vertices.len() {
                    edge_b = 0;
                    edge_a += 1;
                }
                return Ok(NormPhase::CheckPolygonHoles { poly_idx, hole_a, hole_b: Some(hb), edge_a, edge_b });
            }
            if point_in_ring_i32(&ha_ring.vertices, hb_ring.vertices[0]) == PointInRing::Inside {
                return Err(TopDownInputError::HoleNestedInHole {
                    parent_kind: pkind,
                    parent_index: poly.orig_index,
                    outer_hole: hole_a,
                    inner_hole: hb,
                }
                .into());
            }
            if point_in_ring_i32(&hb_ring.vertices, ha_ring.vertices[0]) == PointInRing::Inside {
                return Err(TopDownInputError::HoleNestedInHole {
                    parent_kind: pkind,
                    parent_index: poly.orig_index,
                    outer_hole: hb,
                    inner_hole: hole_a,
                }
                .into());
            }
            return Ok(NormPhase::CheckPolygonHoles { poly_idx, hole_a, hole_b: Some(hb + 1), edge_a: 0, edge_b: 0 });
        }

        let outer = &poly.outer;
        let hole = &poly.holes[hole_a];
        if !outer.bounds.intersects_closed(hole.bounds) {
            return Err(
                TopDownInputError::HoleOutsideOuter { parent_kind: pkind, parent_index: poly.orig_index, hole_index: hole_a }.into()
            );
        }
        if edge_a < hole.vertices.len() {
            let (a0, a1) = ring_edge(&hole.vertices, edge_a);
            let (b0, b1) = ring_edge(&outer.vertices, edge_b);
            if segments_intersect_closed_i64(a0, a1, b0, b1) {
                return Err(TopDownInputError::HoleIntersectsOrTouchesOuter {
                    parent_kind: pkind,
                    parent_index: poly.orig_index,
                    hole_index: hole_a,
                }
                .into());
            }
            edge_b += 1;
            if edge_b >= outer.vertices.len() {
                edge_b = 0;
                edge_a += 1;
            }
            return Ok(NormPhase::CheckPolygonHoles { poly_idx, hole_a, hole_b: None, edge_a, edge_b });
        }
        if point_in_ring_i32(&outer.vertices, hole.vertices[0]) != PointInRing::Inside {
            return Err(
                TopDownInputError::HoleOutsideOuter { parent_kind: pkind, parent_index: poly.orig_index, hole_index: hole_a }.into()
            );
        }
        Ok(NormPhase::CheckPolygonHoles { poly_idx, hole_a, hole_b: Some(hole_a + 1), edge_a: 0, edge_b: 0 })
    }

    fn step_walkable_disjoint(
        &self,
        a: usize,
        b: usize,
        mode: u8,
        sub_ring: usize,
        mut edge_a: usize,
        mut edge_b: usize,
    ) -> Result<NormPhase, BakeError> {
        if a + 1 >= self.walkable_count {
            return Ok(NormPhase::NormalizeLinks { idx: 0 });
        }
        if b >= self.walkable_count {
            return Ok(NormPhase::CheckWalkableDisjoint { a: a + 1, b: a + 2, mode: 0, sub_ring: 0, edge_a: 0, edge_b: 0 });
        }
        let pa = &self.polys[a];
        let pb = &self.polys[b];
        if !pa.outer.bounds.intersects_closed(pb.outer.bounds) {
            return Ok(NormPhase::CheckWalkableDisjoint { a, b: b + 1, mode: 0, sub_ring: 0, edge_a: 0, edge_b: 0 });
        }
        let (ring_a, ring_b) = match mode {
            0 => (&pa.outer, &pb.outer),
            1 => {
                if sub_ring >= pb.holes.len() {
                    return Ok(NormPhase::CheckWalkableDisjoint { a, b, mode: 2, sub_ring: 0, edge_a: 0, edge_b: 0 });
                }
                (&pa.outer, &pb.holes[sub_ring])
            }
            _ => {
                if sub_ring >= pa.holes.len() {
                    if point_in_pending_walkable(pa, pb.outer.vertices[0]) || point_in_pending_walkable(pb, pa.outer.vertices[0]) {
                        return Err(TopDownInputError::WalkableRingsOverlapOrTouch { ring_a: pa.orig_index, ring_b: pb.orig_index }.into());
                    }
                    return Ok(NormPhase::CheckWalkableDisjoint { a, b: b + 1, mode: 0, sub_ring: 0, edge_a: 0, edge_b: 0 });
                }
                (&pa.holes[sub_ring], &pb.outer)
            }
        };
        if !ring_a.bounds.intersects_closed(ring_b.bounds) {
            let (nm, ns) = if mode == 0 { (1, 0) } else { (mode, sub_ring + 1) };
            return Ok(NormPhase::CheckWalkableDisjoint { a, b, mode: nm, sub_ring: ns, edge_a: 0, edge_b: 0 });
        }
        if edge_a < ring_a.vertices.len() {
            let (a0, a1) = ring_edge(&ring_a.vertices, edge_a);
            let (b0, b1) = ring_edge(&ring_b.vertices, edge_b);
            if segments_intersect_closed_i64(a0, a1, b0, b1) {
                return Err(TopDownInputError::WalkableRingsOverlapOrTouch { ring_a: pa.orig_index, ring_b: pb.orig_index }.into());
            }
            edge_b += 1;
            if edge_b >= ring_b.vertices.len() {
                edge_b = 0;
                edge_a += 1;
            }
            return Ok(NormPhase::CheckWalkableDisjoint { a, b, mode, sub_ring, edge_a, edge_b });
        }
        let (nm, ns) = if mode == 0 { (1, 0) } else { (mode, sub_ring + 1) };
        Ok(NormPhase::CheckWalkableDisjoint { a, b, mode: nm, sub_ring: ns, edge_a: 0, edge_b: 0 })
    }

    fn step_normalize_links(&mut self, idx: usize) -> Result<NormPhase, BakeError> {
        if idx >= self.input.links.len() {
            self.input.links = Vec::new();
            self.seen_link_ids.clear();
            return Ok(NormPhase::Canonicalize);
        }
        let norm = normalize_link(idx, self.input.links[idx], self.quantizer)?;
        if norm.id != 0 {
            if self.seen_link_ids.contains(&norm.id) {
                return Err(TopDownInputError::InvalidLink { link_index: idx, reason: "duplicate non-zero link id" }.into());
            }
            self.seen_link_ids.push(norm.id);
        }
        self.links.push(norm);
        Ok(NormPhase::NormalizeLinks { idx: idx + 1 })
    }

    fn finish_canonicalize(&mut self) -> NormalizedTopDown {
        let mut walkable = Vec::new();
        let mut obstacles = Vec::new();
        let mut zones = Vec::new();

        for mut p in self.polys.drain(..) {
            p.holes.sort();
            match p.parent_kind {
                ParentKind::Walkable => walkable.push(NormalizedPolygon {
                    outer: p.outer,
                    holes: p.holes.into_boxed_slice(),
                    area: p.area,
                    source_id: p.source_id,
                }),
                ParentKind::Obstacle => obstacles.push(NormalizedPolygon {
                    outer: p.outer,
                    holes: p.holes.into_boxed_slice(),
                    area: p.area,
                    source_id: p.source_id,
                }),
                ParentKind::Zone => zones.push(NormalizedZone {
                    outer: p.outer,
                    holes: p.holes.into_boxed_slice(),
                    area: p.area,
                    priority: p.priority,
                    source_id: p.source_id,
                }),
            }
        }

        walkable.sort_by(cmp_poly);
        obstacles.sort_by(cmp_poly);
        zones.sort_by(cmp_zone);
        self.links.sort();

        let mut walkable_bounds = walkable[0].outer.bounds;
        for w in &walkable[1..] {
            walkable_bounds = union_aabb2q(walkable_bounds, w.outer.bounds);
        }

        NormalizedTopDown {
            quantizer: self.quantizer,
            settings: self.settings,
            walkable: walkable.into_boxed_slice(),
            obstacles: obstacles.into_boxed_slice(),
            zones: zones.into_boxed_slice(),
            links: std::mem::take(&mut self.links).into_boxed_slice(),
            walkable_bounds,
            input_hash: [0u8; 32],
        }
    }

    fn quantize_ring(&mut self, raw: &[Vec2], ring_kind: RingKind, ring_index: usize) -> Result<NormalizedRing, BakeError> {
        self.total_rings_seen += 1;
        if self.total_rings_seen > self.limits.max_input_rings {
            return Err(BakeError::Limit {
                what: "input_rings",
                value: self.total_rings_seen as u64,
                limit: self.limits.max_input_rings as u64,
            });
        }
        self.total_points_seen = self.total_points_seen.saturating_add(raw.len());
        if self.total_points_seen > self.limits.max_input_points {
            return Err(BakeError::Limit {
                what: "input_points",
                value: self.total_points_seen as u64,
                limit: self.limits.max_input_points as u64,
            });
        }

        let origin = self.quantizer.origin();
        let mut verts: Vec<(i32, i32)> = Vec::with_capacity(raw.len());
        for (vi, v) in raw.iter().enumerate() {
            if !v.x.is_finite() || !v.y.is_finite() {
                return Err(TopDownInputError::NonFiniteCoord { ring_kind, ring_index, vertex_index: vi }.into());
            }
            let x = self.quantizer.quantize_coord(v.x, origin.x).map_err(|_| TopDownInputError::CoordOutOfRange {
                ring_kind,
                ring_index,
                vertex_index: vi,
            })?;
            let y = self.quantizer.quantize_coord(v.y, origin.y).map_err(|_| TopDownInputError::CoordOutOfRange {
                ring_kind,
                ring_index,
                vertex_index: vi,
            })?;
            if verts.last() != Some(&(x, y)) {
                verts.push((x, y));
            }
        }
        while verts.len() > 1 && verts.first() == verts.last() {
            verts.pop();
        }
        if verts.len() < 3 {
            return Err(TopDownInputError::TooFewVertices { ring_kind, ring_index, count: verts.len() }.into());
        }

        let p0 = verts[0];
        let p1 = verts[1];
        let mut all_collinear = true;
        let mut area2 = 0i128;
        for i in 1..(verts.len() - 1) {
            let tri = orient2d_i32(p0, verts[i], verts[i + 1]);
            if orient2d_i32(p0, p1, verts[i + 1]) != 0 {
                all_collinear = false;
            }
            area2 = area2.checked_add(tri).ok_or(TopDownInputError::Overflow { what: "ring signed area" })?;
        }
        if all_collinear {
            return Err(TopDownInputError::TooFewVertices { ring_kind, ring_index, count: 2 }.into());
        }
        // Defer non-collinear `area2 == 0` rejection until after self-intersection checks so
        // symmetric bow-ties report `SelfIntersection` instead of `TooFewVertices`.
        if area2 < 0 {
            verts.reverse();
            area2 = -area2;
        }
        if let Some((min_idx, _)) = verts.iter().enumerate().min_by_key(|&(_, pt)| pt) {
            verts.rotate_left(min_idx);
        }
        let bounds = Aabb2Q::from_points(&verts).ok_or(TopDownInputError::TooFewVertices { ring_kind, ring_index, count: 0 })?;
        Ok(NormalizedRing { vertices: verts.into_boxed_slice(), bounds, twice_area: area2 })
    }

    fn push_pending_ring(&mut self, parent_kind: ParentKind, parent_index: usize, is_hole: bool, ring: NormalizedRing) {
        let n = ring.vertices.len();
        let mut edges = Vec::with_capacity(n);
        for ei in 0..n {
            let a = ring.vertices[ei];
            let b = ring.vertices[(ei + 1) % n];
            edges.push(SweepEdge { min_x: a.0.min(b.0), max_x: a.0.max(b.0), edge_idx: ei });
        }
        edges.sort_by_key(|e| (e.min_x, e.max_x, e.edge_idx));
        self.pending_rings.push(PendingRing { parent_kind, parent_index, is_hole, ring, edges, i: 0, j: 1 });
    }
}

/// Synchronously run [`NormalizeTopDownJob`] to completion (single shared implementation).
pub fn normalize_topdown_blocking(
    input: &TopDownInput,
    quantizer: Quantizer,
    top_down: TopDownBakeConfig,
    limits: BakeLimits,
) -> Result<NormalizedTopDown, BakeError> {
    let mut job = NormalizeTopDownJob::new(input.clone(), quantizer, top_down, limits)?;
    loop {
        if let Some(norm) = job.step(u64::MAX, None)? {
            return Ok(norm);
        }
    }
}

fn point_in_pending_walkable(poly: &PendingPoly, p: (i32, i32)) -> bool {
    if !poly.outer.bounds.contains_point(p) || point_in_ring_i32(&poly.outer.vertices, p) != PointInRing::Inside {
        return false;
    }
    for hole in &poly.holes {
        if hole.bounds.contains_point(p) && point_in_ring_i32(&hole.vertices, p) != PointInRing::Outside {
            return false;
        }
    }
    true
}
