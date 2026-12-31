//! Read-only, deterministic extraction of navigation meshes, live searches and paths into a
//! [`NavDebugSink`]. Never mutates navigation state and performs zero work when not called.

use efeengine_core::math::{Vec2, Vec3};

use crate::debug::types::{
    COLOR_BLOCKED, COLOR_CLOSED, COLOR_CORRIDOR, COLOR_DROP, COLOR_FRONTIER, COLOR_JUMP, COLOR_LADDER, COLOR_OTHER_LINK, COLOR_OUTLINE,
    COLOR_PARTIAL, COLOR_PATH, COLOR_PORTAL, COLOR_SELECTED, COLOR_WAYPOINT_EDGE, NavDebugLayers, NavDebugLine, NavDebugOptions,
    NavDebugSink, NavDebugStats, area_color,
};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{ActionKind, ActionRecord, Region, RegionKind, Transition, TransitionKind};
use crate::ids::RegionId;
use crate::query::astar::NavSearch;
use crate::query::path::{NavPath, PathOutcome};
use crate::query::scratch::NO_PARENT;
use crate::units::{NavBounds, NavMode, NavPoint, QPoint, Quantizer};

/// Number of linear segments used to approximate each jump arc.
const JUMP_ARC_SEGMENTS: usize = 8;

/// Enforces `max_segments` while counting every omitted segment accurately.
pub(crate) struct LimitedSink<'a> {
    inner: &'a mut dyn NavDebugSink,
    max_segments: usize,
    bounds: Option<NavBounds>,
    surface_offset: f32,
    marker_radius: f32,
    pub(crate) stats: NavDebugStats,
}

impl<'a> LimitedSink<'a> {
    pub(crate) fn new(inner: &'a mut dyn NavDebugSink, options: &NavDebugOptions) -> Self {
        Self {
            inner,
            max_segments: options.max_segments,
            bounds: options.bounds,
            surface_offset: options.surface_offset,
            marker_radius: options.marker_radius.max(0.0),
            stats: NavDebugStats::default(),
        }
    }

    fn lift(&self, mode: NavMode, p: NavPoint) -> NavPoint {
        if mode == NavMode::Ground3D && self.surface_offset != 0.0 {
            match p {
                NavPoint::Three(v) => NavPoint::Three(Vec3::new(v.x, v.y + self.surface_offset, v.z)),
                other @ NavPoint::Two(_) => other,
            }
        } else {
            p
        }
    }

    fn emit_raw(&mut self, start: NavPoint, end: NavPoint, color: [f32; 4]) {
        if let Some(bounds) = self.bounds
            && !segment_intersects_bounds(start, end, bounds)
        {
            return;
        }
        if self.stats.emitted >= self.max_segments {
            self.stats.omitted += 1;
            self.stats.truncated = true;
            return;
        }
        self.stats.emitted += 1;
        self.inner.line(NavDebugLine { start, end, color });
    }

    fn emit_point_segment(&mut self, mode: NavMode, start: NavPoint, end: NavPoint, color: [f32; 4]) {
        self.emit_raw(self.lift(mode, start), self.lift(mode, end), color);
    }

    fn emit_cross(&mut self, mode: NavMode, center: NavPoint, radius: f32, color: [f32; 4]) {
        let r = radius.max(0.0);
        if r == 0.0 {
            return;
        }
        let c = self.lift(mode, center);
        match (mode, c) {
            (NavMode::Ground3D, NavPoint::Three(v)) => {
                self.emit_raw(NavPoint::Three(Vec3::new(v.x - r, v.y, v.z)), NavPoint::Three(Vec3::new(v.x + r, v.y, v.z)), color);
                self.emit_raw(NavPoint::Three(Vec3::new(v.x, v.y, v.z - r)), NavPoint::Three(Vec3::new(v.x, v.y, v.z + r)), color);
            }
            (_, NavPoint::Two(v)) => {
                self.emit_raw(NavPoint::Two(Vec2::new(v.x - r, v.y)), NavPoint::Two(Vec2::new(v.x + r, v.y)), color);
                self.emit_raw(NavPoint::Two(Vec2::new(v.x, v.y - r)), NavPoint::Two(Vec2::new(v.x, v.y + r)), color);
            }
            _ => {}
        }
    }

    fn emit_jump_arc(&mut self, mode: NavMode, takeoff: NavPoint, landing: NavPoint, color: [f32; 4]) {
        let a = self.lift(mode, takeoff);
        let b = self.lift(mode, landing);
        match (mode, a, b) {
            (NavMode::TopDown2D, _, _) => {
                self.emit_raw(a, b, color);
            }
            (NavMode::Platform2D, NavPoint::Two(p0), NavPoint::Two(p1)) => {
                let dist = p0.distance(p1);
                let lift = (dist * 0.25).max(self.marker_radius * 2.0);
                let mut prev = p0;
                for step in 1..=JUMP_ARC_SEGMENTS {
                    let t = step as f32 / JUMP_ARC_SEGMENTS as f32;
                    let arch = 4.0 * t * (1.0 - t) * lift;
                    let cur = if step == JUMP_ARC_SEGMENTS { p1 } else { p0.lerp(p1, t) + Vec2::new(0.0, arch) };
                    self.emit_raw(NavPoint::Two(prev), NavPoint::Two(cur), color);
                    prev = cur;
                }
            }
            (NavMode::Ground3D, NavPoint::Three(p0), NavPoint::Three(p1)) => {
                let dist = p0.distance(p1);
                let lift = (dist * 0.25).max(self.marker_radius * 2.0);
                let mut prev = p0;
                for step in 1..=JUMP_ARC_SEGMENTS {
                    let t = step as f32 / JUMP_ARC_SEGMENTS as f32;
                    let arch = 4.0 * t * (1.0 - t) * lift;
                    let cur = if step == JUMP_ARC_SEGMENTS { p1 } else { p0.lerp(p1, t) + Vec3::new(0.0, arch, 0.0) };
                    self.emit_raw(NavPoint::Three(prev), NavPoint::Three(cur), color);
                    prev = cur;
                }
            }
            _ => self.emit_raw(a, b, color),
        }
    }
}

/// Extract debug segments for a standalone [`NavMesh`] into `sink`.
pub fn debug_draw_mesh(mesh: &NavMesh, options: &NavDebugOptions, sink: &mut dyn NavDebugSink) -> NavDebugStats {
    let mut limited = LimitedSink::new(sink, options);
    emit_mesh_into(mesh, options, &mut limited);
    limited.stats
}

/// Extract frontier and closed search states from a live [`NavSearch`] into `sink`.
///
/// Reads `search` through a shared reference and never alters the search state or ordering.
pub fn debug_draw_search(search: &NavSearch, options: &NavDebugOptions, sink: &mut dyn NavDebugSink) -> NavDebugStats {
    let mut limited = LimitedSink::new(sink, options);
    emit_search_into(search, options.layers, &mut limited);
    limited.stats
}

/// Extract a finished (complete or partial) [`NavPath`] and, when `mesh` is supplied, its raw
/// region corridor into `sink`.
pub fn debug_draw_path(
    path: &NavPath,
    mode: NavMode,
    mesh: Option<&NavMesh>,
    options: &NavDebugOptions,
    sink: &mut dyn NavDebugSink,
) -> NavDebugStats {
    let mut limited = LimitedSink::new(sink, options);
    emit_path_into(path, mode, mesh, options.layers, &mut limited);
    limited.stats
}

pub(crate) fn emit_mesh_into(mesh: &NavMesh, options: &NavDebugOptions, out: &mut LimitedSink<'_>) {
    let layers = options.layers;
    if layers.is_empty() {
        return;
    }
    let mode = mesh.mode();
    let q = mesh.quantizer();
    let regions = mesh.regions();
    let transitions = mesh.transitions();
    let portals = mesh.portals();
    let actions = mesh.actions();

    for region in regions {
        // A region outside the view may still own an edge that reaches into it: two-way edges are
        // drawn once, by the region with the lower id. So only its shape is left out here, and
        // `emit_raw` culls the edges one by one.
        let visible = options.bounds.is_none_or(|bounds| bounds_intersect(q.dequantize_bounds(mode, region.bounds), bounds));
        out.stats.regions_visited += usize::from(visible);
        let verts = mesh.region_vertices(region);
        let r_trans = mesh.region_transitions(region);

        if visible && layers.contains(NavDebugLayers::OUTLINES) {
            emit_region_shape(mode, q, region.kind, verts, out.marker_radius, COLOR_OUTLINE, out);
        }

        if visible && layers.contains(NavDebugLayers::BLOCKED_BOUNDARIES) && region.kind == RegionKind::ConvexPolygon {
            emit_blocked_polygon_edges(mode, q, verts, r_trans, portals, out);
        }

        if visible && layers.contains(NavDebugLayers::AREA_BOUNDARIES) && region.kind != RegionKind::ConvexPolygon && region.area != 0 {
            emit_region_shape(mode, q, region.kind, verts, out.marker_radius * 1.15, area_color(region.area), out);
        }
    }

    // A second pass, so that no outline of a neighbour covers a portal on the shared edge.
    for region in regions {
        let verts = mesh.region_vertices(region);
        let r_trans = mesh.region_transitions(region);

        for t in r_trans {
            out.stats.transitions_visited += 1;
            if !t.enabled {
                continue;
            }
            match t.kind {
                TransitionKind::Portal => {
                    let Some(p) = portals.get(t.portal_or_action as usize) else { continue };
                    let reciprocal_enabled =
                        p.reciprocal != u32::MAX && transitions.get(p.reciprocal as usize).is_some_and(|rt| rt.enabled);
                    if reciprocal_enabled && t.id > p.reciprocal {
                        continue;
                    }
                    let start = q.dequantize_point(mode, p.right);
                    let end = q.dequantize_point(mode, p.left);
                    if layers.contains(NavDebugLayers::PORTALS) {
                        out.emit_point_segment(mode, start, end, COLOR_PORTAL);
                    }
                    if layers.contains(NavDebugLayers::AREA_BOUNDARIES)
                        && let Some(to_r) = regions.get(t.to as usize)
                        && to_r.area != region.area
                    {
                        out.emit_point_segment(mode, start, end, area_color(to_r.area.max(region.area)));
                    }
                }
                TransitionKind::WaypointEdge => {
                    let reverse_enabled = has_enabled_reverse_waypoint_edge(mesh, t.from, t.to);
                    if reverse_enabled && t.from > t.to {
                        continue;
                    }
                    let Some(from_q) = verts.first().copied() else { continue };
                    let Some(to_r) = regions.get(t.to as usize) else { continue };
                    let Some(to_q) = mesh.region_vertices(to_r).first().copied() else { continue };
                    let start = q.dequantize_point(mode, from_q);
                    let end = q.dequantize_point(mode, to_q);
                    if layers.contains(NavDebugLayers::WAYPOINT_EDGES) {
                        out.emit_point_segment(mode, start, end, COLOR_WAYPOINT_EDGE);
                    }
                    if layers.contains(NavDebugLayers::AREA_BOUNDARIES) && to_r.area != region.area {
                        out.emit_point_segment(mode, start, end, area_color(to_r.area.max(region.area)));
                    }
                }
                TransitionKind::Link => {
                    let Some(act) = actions.get(t.portal_or_action as usize) else { continue };
                    if t.link_id != 0 && has_enabled_reverse_link(mesh, t.from, t.to, t.link_id) && t.from > t.to {
                        continue;
                    }
                    emit_link(mode, q, act, layers, out);
                }
            }
        }

        if layers.contains(NavDebugLayers::SELECTED_REGION) && options.selected_region == Some(RegionId(region.id)) {
            emit_region_shape(mode, q, region.kind, verts, out.marker_radius * 1.4, COLOR_SELECTED, out);
        }
    }
}

pub(crate) fn emit_search_into(search: &NavSearch, layers: NavDebugLayers, out: &mut LimitedSink<'_>) {
    let draw_frontier = layers.contains(NavDebugLayers::FRONTIER);
    let draw_closed = layers.contains(NavDebugLayers::CLOSED_STATES);
    if !draw_frontier && !draw_closed {
        return;
    }
    let mesh = search.snapshot().mesh();
    let mode = mesh.mode();
    let q = mesh.quantizer();
    let nodes = search.debug_nodes();

    for (slot, node) in nodes.iter().enumerate() {
        let is_closed = node.closed;
        let is_frontier = !is_closed && search.debug_is_frontier(slot);
        if !is_closed && !is_frontier {
            continue;
        }
        let (want, color) = if is_closed {
            out.stats.closed_states += 1;
            (draw_closed, COLOR_CLOSED)
        } else {
            out.stats.frontier_states += 1;
            (draw_frontier, COLOR_FRONTIER)
        };
        if !want {
            continue;
        }
        let pt = q.dequantize_q2_point(mode, node.entry);
        if node.parent_slot == NO_PARENT {
            out.emit_cross(mode, pt, out.marker_radius * 0.75, color);
        } else if let Some(parent) = nodes.get(node.parent_slot as usize) {
            let parent_pt = q.dequantize_q2_point(mode, parent.entry);
            out.emit_point_segment(mode, parent_pt, pt, color);
        }
    }
}

pub(crate) fn emit_path_into(path: &NavPath, mode: NavMode, mesh: Option<&NavMesh>, layers: NavDebugLayers, out: &mut LimitedSink<'_>) {
    if layers.contains(NavDebugLayers::CORRIDOR)
        && let Some(m) = mesh
    {
        let corridor = path.corridor();
        let mut prev_center: Option<NavPoint> = None;
        let mut emitted_edge = false;
        for rr in corridor {
            let Some(region) = m.regions().get(rr.region as usize) else { continue };
            let center = region_center(m, region);
            if let Some(prev) = prev_center {
                out.emit_point_segment(mode, prev, center, COLOR_CORRIDOR);
                emitted_edge = true;
            }
            prev_center = Some(center);
        }
        if !emitted_edge && let Some(center) = prev_center {
            out.emit_cross(mode, center, out.marker_radius, COLOR_CORRIDOR);
        }
    }

    let pts = path.points();
    out.stats.path_points += pts.len();
    if layers.contains(NavDebugLayers::PATH) {
        if pts.len() == 1 {
            out.emit_cross(mode, pts[0].position, out.marker_radius, COLOR_PATH);
        } else {
            for pair in pts.windows(2) {
                out.emit_point_segment(mode, pair[0].position, pair[1].position, COLOR_PATH);
            }
        }
    }

    if layers.contains(NavDebugLayers::PARTIAL_ENDPOINT) && matches!(path.outcome, PathOutcome::Partial(_)) {
        out.emit_cross(mode, path.reached_goal, out.marker_radius * 1.4, COLOR_PARTIAL);
    }
}

fn emit_region_shape(
    mode: NavMode,
    q: Quantizer,
    kind: RegionKind,
    verts: &[QPoint],
    marker_radius: f32,
    color: [f32; 4],
    out: &mut LimitedSink<'_>,
) {
    match kind {
        RegionKind::ConvexPolygon => {
            let n = verts.len();
            if n < 2 {
                return;
            }
            for i in 0..n {
                let a = q.dequantize_point(mode, verts[i]);
                let b = q.dequantize_point(mode, verts[(i + 1) % n]);
                out.emit_point_segment(mode, a, b, color);
            }
        }
        RegionKind::SurfaceInterval => {
            if verts.len() == 2 {
                out.emit_point_segment(mode, q.dequantize_point(mode, verts[0]), q.dequantize_point(mode, verts[1]), color);
            }
        }
        RegionKind::Waypoint => {
            if let Some(&v) = verts.first() {
                out.emit_cross(mode, q.dequantize_point(mode, v), marker_radius, color);
            }
        }
    }
}

fn emit_blocked_polygon_edges(
    mode: NavMode,
    q: Quantizer,
    verts: &[QPoint],
    outgoing: &[Transition],
    portals: &[crate::graph::region::PortalEdge],
    out: &mut LimitedSink<'_>,
) {
    let n = verts.len();
    for edge_idx in 0..n {
        let a = verts[edge_idx];
        let b = verts[(edge_idx + 1) % n];
        let (au, av) = a.plane(mode);
        let (bu, bv) = b.plane(mode);
        let du = bu as i128 - au as i128;
        let dv = bv as i128 - av as i128;
        let len_sq = du * du + dv * dv;
        if len_sq == 0 {
            continue;
        }

        // Exact integer projection intervals covered by enabled portals on this edge.
        let mut covered: Vec<(i128, i128, QPoint, QPoint)> = Vec::new();
        for t in outgoing {
            if !t.enabled || t.kind != TransitionKind::Portal {
                continue;
            }
            let Some(p) = portals.get(t.portal_or_action as usize) else { continue };
            if p.edge_index as usize != edge_idx {
                continue;
            }
            let (ru, rv) = p.right.plane(mode);
            let (lu, lv) = p.left.plane(mode);
            let tr = ((ru as i128 - au as i128) * du + (rv as i128 - av as i128) * dv).clamp(0, len_sq);
            let tl = ((lu as i128 - au as i128) * du + (lv as i128 - av as i128) * dv).clamp(0, len_sq);
            let (t0, t1, p0, p1) = if tr <= tl { (tr, tl, p.right, p.left) } else { (tl, tr, p.left, p.right) };
            if t1 > t0 {
                covered.push((t0, t1, p0, p1));
            }
        }
        if covered.is_empty() {
            out.emit_point_segment(mode, q.dequantize_point(mode, a), q.dequantize_point(mode, b), COLOR_BLOCKED);
            continue;
        }
        covered.sort_by_key(|&(t0, t1, _, _)| (t0, t1));
        let mut cursor_t: i128 = 0;
        let mut cursor_p = a;
        for (t0, t1, p0, p1) in covered {
            if t0 > cursor_t {
                out.emit_point_segment(mode, q.dequantize_point(mode, cursor_p), q.dequantize_point(mode, p0), COLOR_BLOCKED);
            }
            if t1 > cursor_t {
                cursor_t = t1;
                cursor_p = p1;
            }
        }
        if cursor_t < len_sq {
            out.emit_point_segment(mode, q.dequantize_point(mode, cursor_p), q.dequantize_point(mode, b), COLOR_BLOCKED);
        }
    }
}

fn emit_link(mode: NavMode, q: Quantizer, act: &ActionRecord, layers: NavDebugLayers, out: &mut LimitedSink<'_>) {
    let takeoff = q.dequantize_point(mode, act.takeoff);
    let landing = q.dequantize_point(mode, act.landing);
    match act.kind {
        ActionKind::Jump => {
            if layers.contains(NavDebugLayers::JUMP_LINKS) {
                out.emit_jump_arc(mode, takeoff, landing, COLOR_JUMP);
            }
        }
        ActionKind::Drop | ActionKind::DropThrough => {
            if layers.contains(NavDebugLayers::DROPS) {
                out.emit_point_segment(mode, takeoff, landing, COLOR_DROP);
            }
        }
        ActionKind::Ladder => {
            if layers.contains(NavDebugLayers::LADDERS) {
                out.emit_point_segment(mode, takeoff, landing, COLOR_LADDER);
            }
        }
        ActionKind::Step | ActionKind::Door | ActionKind::Lift | ActionKind::Teleport | ActionKind::Custom => {
            if layers.contains(NavDebugLayers::OTHER_LINKS) {
                out.emit_point_segment(mode, takeoff, landing, COLOR_OTHER_LINK);
            }
        }
    }
}

fn has_enabled_reverse_waypoint_edge(mesh: &NavMesh, from: u32, to: u32) -> bool {
    let Some(to_r) = mesh.regions().get(to as usize) else { return false };
    mesh.region_transitions(to_r).iter().any(|rt| rt.enabled && rt.kind == TransitionKind::WaypointEdge && rt.to == from)
}

fn has_enabled_reverse_link(mesh: &NavMesh, from: u32, to: u32, link_id: u64) -> bool {
    let Some(to_r) = mesh.regions().get(to as usize) else { return false };
    mesh.region_transitions(to_r).iter().any(|rt| rt.enabled && rt.kind == TransitionKind::Link && rt.to == from && rt.link_id == link_id)
}

fn region_center(mesh: &NavMesh, region: &Region) -> NavPoint {
    let verts = mesh.region_vertices(region);
    let n = verts.len().max(1) as f64;
    let (mut sx, mut sy, mut sz) = (0.0_f64, 0.0_f64, 0.0_f64);
    for v in verts {
        sx += f64::from(v.x);
        sy += f64::from(v.y);
        sz += f64::from(v.z);
    }
    let q = mesh.quantizer();
    let inv = 1.0 / (n * f64::from(q.quanta_per_unit()));
    let origin = q.origin();
    let x = (sx * inv + f64::from(origin.x)) as f32;
    let y = (sy * inv + f64::from(origin.y)) as f32;
    if mesh.mode().is_2d() {
        NavPoint::Two(Vec2::new(x, y))
    } else {
        let z = (sz * inv + f64::from(origin.z)) as f32;
        NavPoint::Three(Vec3::new(x, y, z))
    }
}

fn bounds_intersect(a: NavBounds, b: NavBounds) -> bool {
    match (a.min, a.max, b.min, b.max) {
        (NavPoint::Two(a0), NavPoint::Two(a1), NavPoint::Two(b0), NavPoint::Two(b1)) => {
            let (blo, bhi) = (b0.min(b1), b0.max(b1));
            a1.x >= blo.x && a0.x <= bhi.x && a1.y >= blo.y && a0.y <= bhi.y
        }
        (NavPoint::Three(a0), NavPoint::Three(a1), NavPoint::Three(b0), NavPoint::Three(b1)) => {
            let (blo, bhi) = (b0.min(b1), b0.max(b1));
            a1.x >= blo.x && a0.x <= bhi.x && a1.y >= blo.y && a0.y <= bhi.y && a1.z >= blo.z && a0.z <= bhi.z
        }
        _ => false,
    }
}

fn segment_intersects_bounds(a: NavPoint, b: NavPoint, bounds: NavBounds) -> bool {
    let seg_bounds = match (a, b) {
        (NavPoint::Two(p0), NavPoint::Two(p1)) => NavBounds { min: NavPoint::Two(p0.min(p1)), max: NavPoint::Two(p0.max(p1)) },
        (NavPoint::Three(p0), NavPoint::Three(p1)) => NavBounds { min: NavPoint::Three(p0.min(p1)), max: NavPoint::Three(p0.max(p1)) },
        _ => return false,
    };
    bounds_intersect(seg_bounds, bounds)
}
