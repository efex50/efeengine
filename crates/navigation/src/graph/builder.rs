//! Authored navigation graph and convex polygon mesh builder.

use efeengine_core::math::Vec2;

use crate::config::AgentProfile;
use crate::error::{NavError, TopologyError};
use crate::geometry::distance::dist_sq_qpoint;
use crate::geometry::predicates::{PolygonCheck, on_segment_i64, segment_on_directed_edge_ccw, validate_convex_ccw_plane};
use crate::geometry::projection::{closest_point_on_convex_2d, closest_point_on_convex_3d, closest_point_on_surface_interval};
use crate::graph::mesh::NavMesh;
use crate::graph::region::{
    ActionRecord, LinkDirection, LinkSpec, PortalEdge, Region, RegionKind, Transition, TransitionKind, TransitionSpec,
};
use crate::graph::spatial::SpatialIndex;
use crate::graph::validate::validate_mesh;
use crate::ids::{MapId, RegionId};
use crate::units::{AabbQ, MAX_AREAS, MAX_VERTICES_PER_REGION, NavMode, NavPoint, QPoint, Quantizer};

struct DraftRegion {
    kind: RegionKind,
    area: u8,
    vertices: Vec<QPoint>,
    support: u64,
    bounds: AabbQ,
}

struct DraftTransition {
    from: u32,
    to: u32,
    kind: TransitionKind,
    portal: Option<PortalEdge>,
    action: Option<ActionRecord>,
    area: u8,
    required_capabilities: u32,
    traversal_cost: u64,
    link_id: u64,
    enabled: bool,
    order_added: usize,
}

/// Low-level builder for authored waypoint graphs, convex polygon meshes and platformer intervals.
pub struct NavGraphBuilder {
    mode: NavMode,
    profile: AgentProfile,
    quantizer: Quantizer,
    map_id: MapId,
    regions: Vec<DraftRegion>,
    transitions: Vec<DraftTransition>,
}

impl NavGraphBuilder {
    /// Create a new builder for `mode` and `profile` using the default quantizer for `mode`.
    ///
    /// Uses [`Quantizer::meters`] for `Ground3D` and [`Quantizer::pixels`] is available via
    /// [`with_quantizer`](Self::with_quantizer). Default for all modes is [`Quantizer::meters`].
    pub fn new(mode: NavMode, profile: AgentProfile) -> Self {
        Self { mode, profile, quantizer: Quantizer::meters(), map_id: MapId::INVALID, regions: Vec::new(), transitions: Vec::new() }
    }

    /// Override the coordinate quantizer (validated on [`build`](Self::build)).
    pub fn with_quantizer(mut self, quantizer: Quantizer) -> Self {
        self.quantizer = quantizer;
        self
    }

    /// Assign a runtime [`MapId`] stamped onto produced [`RegionRef`](crate::RegionRef)s.
    pub fn with_map_id(mut self, map_id: MapId) -> Self {
        self.map_id = map_id;
        self
    }

    /// Add an authored waypoint node.
    pub fn add_waypoint(&mut self, position: NavPoint, area: u8) -> Result<RegionId, NavError> {
        validate_area(area)?;
        let q = self.quantizer.quantize_point(self.mode, position)?;
        let id = u32::try_from(self.regions.len()).map_err(|_| NavError::Limit)?;
        self.regions.push(DraftRegion {
            kind: RegionKind::Waypoint,
            area,
            vertices: vec![q],
            support: 0,
            bounds: AabbQ { min: q, max: q },
        });
        Ok(RegionId(id))
    }

    /// Add a strictly convex CCW polygon (`3..=8` vertices) for `TopDown2D` or `Ground3D`.
    ///
    /// Winding convention: CCW in XY for `TopDown2D`; CCW viewed down from `+Y` (normal `+Y`) for `Ground3D`.
    pub fn add_polygon(&mut self, vertices: &[NavPoint], area: u8) -> Result<RegionId, NavError> {
        if self.mode == NavMode::Platform2D {
            return Err(NavError::WrongDimension);
        }
        validate_area(area)?;
        if !(3..=MAX_VERTICES_PER_REGION).contains(&vertices.len()) {
            return Err(NavError::InvalidArgument);
        }
        let mut qverts = Vec::with_capacity(vertices.len());
        for &v in vertices {
            qverts.push(self.quantizer.quantize_point(self.mode, v)?);
        }
        match validate_convex_ccw_plane(self.mode, &qverts) {
            PolygonCheck::Valid => {}
            PolygonCheck::InvalidCount => return Err(NavError::InvalidArgument),
            PolygonCheck::SelfIntersecting | PolygonCheck::NonConvexOrCw => return Err(NavError::UnsupportedGeometry),
        }
        let bounds = AabbQ::from_points(&qverts).ok_or(NavError::InvalidArgument)?;
        let id = u32::try_from(self.regions.len()).map_err(|_| NavError::Limit)?;
        self.regions.push(DraftRegion { kind: RegionKind::ConvexPolygon, area, vertices: qverts, support: 0, bounds });
        Ok(RegionId(id))
    }

    /// Add a walkable `Platform2D` surface interval between `a` and `b`.
    ///
    /// Endpoints are ordered by increasing `x`; zero horizontal span is rejected.
    pub fn add_surface(&mut self, a: Vec2, b: Vec2, support: u64, area: u8) -> Result<RegionId, NavError> {
        if self.mode != NavMode::Platform2D {
            return Err(NavError::WrongDimension);
        }
        validate_area(area)?;
        let mut qa = self.quantizer.quantize_point(self.mode, NavPoint::Two(a))?;
        let mut qb = self.quantizer.quantize_point(self.mode, NavPoint::Two(b))?;
        if qa.x == qb.x {
            return Err(NavError::UnsupportedGeometry);
        }
        if qa.x > qb.x {
            std::mem::swap(&mut qa, &mut qb);
        }
        let bounds = AabbQ::from_points(&[qa, qb]).ok_or(NavError::InvalidArgument)?;
        let id = u32::try_from(self.regions.len()).map_err(|_| NavError::Limit)?;
        self.regions.push(DraftRegion { kind: RegionKind::SurfaceInterval, area, vertices: vec![qa, qb], support, bounds });
        Ok(RegionId(id))
    }

    /// Add a directed transition from `from` to `to`.
    pub fn connect(&mut self, from: RegionId, to: RegionId, transition: TransitionSpec) -> Result<(), NavError> {
        let from_r = self.regions.get(from.0 as usize).ok_or(NavError::InvalidArgument)?;
        let to_r = self.regions.get(to.0 as usize).ok_or(NavError::InvalidArgument)?;
        let order_added = self.transitions.len();

        match transition {
            TransitionSpec::Portal { right, left, traversal_cost, required_capabilities, link_id } => {
                if from == to || from_r.kind != RegionKind::ConvexPolygon || to_r.kind != RegionKind::ConvexPolygon {
                    return Err(NavError::InvalidArgument);
                }
                let qr = self.quantizer.quantize_point(self.mode, right)?;
                let ql = self.quantizer.quantize_point(self.mode, left)?;
                if qr.plane(self.mode) == ql.plane(self.mode) {
                    return Err(NavError::UnsupportedGeometry);
                }
                let edge_index = find_directed_edge(self.mode, &from_r.vertices, qr, ql).ok_or(NavError::InvalidArgument)?;
                let _ = find_directed_edge(self.mode, &to_r.vertices, ql, qr).ok_or(NavError::InvalidArgument)?;
                self.transitions.push(DraftTransition {
                    from: from.0,
                    to: to.0,
                    kind: TransitionKind::Portal,
                    portal: Some(PortalEdge { edge_index, right: qr, left: ql, reciprocal: u32::MAX }),
                    action: None,
                    area: to_r.area,
                    required_capabilities,
                    traversal_cost,
                    link_id,
                    enabled: true,
                    order_added,
                });
            }
            TransitionSpec::SharedEdge { traversal_cost, required_capabilities, link_id } => {
                if from == to || from_r.kind != RegionKind::ConvexPolygon || to_r.kind != RegionKind::ConvexPolygon {
                    return Err(NavError::InvalidArgument);
                }
                let (edge_index, qr, ql) =
                    find_shared_edge_overlap(self.mode, &from_r.vertices, &to_r.vertices).ok_or(NavError::UnsupportedGeometry)?;
                self.transitions.push(DraftTransition {
                    from: from.0,
                    to: to.0,
                    kind: TransitionKind::Portal,
                    portal: Some(PortalEdge { edge_index, right: qr, left: ql, reciprocal: u32::MAX }),
                    action: None,
                    area: to_r.area,
                    required_capabilities,
                    traversal_cost,
                    link_id,
                    enabled: true,
                    order_added,
                });
            }
            TransitionSpec::WaypointEdge { traversal_cost, required_capabilities, link_id } => {
                if from == to || from_r.kind != RegionKind::Waypoint || to_r.kind != RegionKind::Waypoint {
                    return Err(NavError::InvalidArgument);
                }
                self.transitions.push(DraftTransition {
                    from: from.0,
                    to: to.0,
                    kind: TransitionKind::WaypointEdge,
                    portal: None,
                    action: None,
                    area: to_r.area,
                    required_capabilities,
                    traversal_cost,
                    link_id,
                    enabled: true,
                    order_added,
                });
            }
            TransitionSpec::Link {
                kind,
                takeoff,
                landing,
                area,
                traversal_cost,
                required_capabilities,
                link_id,
                initial_velocity,
                duration_ticks,
                user_tag,
                enabled,
            } => {
                validate_area(area)?;
                let qt = self.quantizer.quantize_point(self.mode, takeoff)?;
                let ql = self.quantizer.quantize_point(self.mode, landing)?;
                if let Some(vel) = initial_velocity
                    && (!vel.matches_mode(self.mode) || !vel.is_finite())
                {
                    return Err(NavError::InvalidArgument);
                }
                self.transitions.push(DraftTransition {
                    from: from.0,
                    to: to.0,
                    kind: TransitionKind::Link,
                    portal: None,
                    action: Some(ActionRecord {
                        kind,
                        link_id,
                        takeoff: qt,
                        landing: ql,
                        initial_velocity,
                        duration_ticks,
                        user_tag,
                        support_id: 0,
                        takeoff_interval: None,
                    }),
                    area,
                    required_capabilities,
                    traversal_cost,
                    link_id,
                    enabled,
                    order_added,
                });
            }
        }
        Ok(())
    }

    /// Connect two regions symmetrically in both directions (`SharedEdge` or `WaypointEdge`).
    pub fn connect_both(&mut self, a: RegionId, b: RegionId, transition: TransitionSpec) -> Result<(), NavError> {
        let reverse = match transition {
            TransitionSpec::Portal { right, left, traversal_cost, required_capabilities, link_id } => {
                TransitionSpec::Portal { right: left, left: right, traversal_cost, required_capabilities, link_id }
            }
            TransitionSpec::SharedEdge { .. } | TransitionSpec::WaypointEdge { .. } => transition,
            TransitionSpec::Link {
                kind,
                takeoff,
                landing,
                area,
                traversal_cost,
                required_capabilities,
                link_id,
                initial_velocity,
                duration_ticks,
                user_tag,
                enabled,
            } => TransitionSpec::Link {
                kind,
                takeoff: landing,
                landing: takeoff,
                area,
                traversal_cost,
                required_capabilities,
                link_id,
                initial_velocity,
                duration_ticks,
                user_tag,
                enabled,
            },
        };
        self.connect(a, b, transition)?;
        self.connect(b, a, reverse)
    }

    /// Automatically add bidirectional portal transitions between every pair of convex polygons that
    /// share a collinear overlapping boundary edge of positive length with matching heights.
    ///
    /// Single-vertex touches and stacked floors at distinct `Y` heights are never linked.
    pub fn connect_shared_edges(&mut self) -> Result<usize, NavError> {
        let n = self.regions.len();
        let mut added = 0usize;
        for i in 0..n {
            if self.regions[i].kind != RegionKind::ConvexPolygon {
                continue;
            }
            for j in (i + 1)..n {
                if self.regions[j].kind != RegionKind::ConvexPolygon {
                    continue;
                }
                if let Some((ei, qr, ql)) = find_shared_edge_overlap(self.mode, &self.regions[i].vertices, &self.regions[j].vertices)
                    && let Some(ej) = find_directed_edge(self.mode, &self.regions[j].vertices, ql, qr)
                {
                    let area_j = self.regions[j].area;
                    let area_i = self.regions[i].area;
                    let o1 = self.transitions.len();
                    self.transitions.push(DraftTransition {
                        from: i as u32,
                        to: j as u32,
                        kind: TransitionKind::Portal,
                        portal: Some(PortalEdge { edge_index: ei, right: qr, left: ql, reciprocal: u32::MAX }),
                        action: None,
                        area: area_j,
                        required_capabilities: 0,
                        traversal_cost: 0,
                        link_id: 0,
                        enabled: true,
                        order_added: o1,
                    });
                    let o2 = self.transitions.len();
                    self.transitions.push(DraftTransition {
                        from: j as u32,
                        to: i as u32,
                        kind: TransitionKind::Portal,
                        portal: Some(PortalEdge { edge_index: ej, right: ql, left: qr, reciprocal: u32::MAX }),
                        action: None,
                        area: area_i,
                        required_capabilities: 0,
                        traversal_cost: 0,
                        link_id: 0,
                        enabled: true,
                        order_added: o2,
                    });
                    added += 2;
                }
            }
        }
        Ok(added)
    }

    /// Resolve and add an off-mesh link using bounded nearest-point projection against regions added so far.
    pub fn add_link(&mut self, link: LinkSpec) -> Result<(), NavError> {
        validate_area(link.area)?;
        link.snap_extent.validate()?;
        if link.id != 0 && self.transitions.iter().any(|t| t.link_id == link.id) {
            return Err(TopologyError::DuplicateLinkId { link_id: link.id }.into());
        }
        let q_from = self.quantizer.quantize_point(self.mode, link.from)?;
        let q_to = self.quantizer.quantize_point(self.mode, link.to)?;
        let h_ext = self.quantizer.quantize_extent_ceil(link.snap_extent.horizontal)?;
        let up = self.quantizer.quantize_extent_ceil(link.snap_extent.up)?;
        let down = self.quantizer.quantize_extent_ceil(link.snap_extent.down)?;

        let (from_r, from_pt) = self.snap_draft(q_from, h_ext, up, down).ok_or(NavError::InvalidArgument)?;
        let (to_r, to_pt) = self.snap_draft(q_to, h_ext, up, down).ok_or(NavError::InvalidArgument)?;
        let takeoff = self.quantizer.dequantize_point(self.mode, from_pt);
        let landing = self.quantizer.dequantize_point(self.mode, to_pt);
        let spec = TransitionSpec::Link {
            kind: link.kind,
            takeoff,
            landing,
            area: link.area,
            traversal_cost: link.traversal_cost,
            required_capabilities: link.required_capabilities,
            link_id: link.id,
            initial_velocity: link.initial_velocity,
            duration_ticks: link.duration_ticks,
            user_tag: link.user_tag,
            enabled: link.enabled,
        };
        match link.direction {
            LinkDirection::Forward => self.connect(RegionId(from_r), RegionId(to_r), spec),
            LinkDirection::Both => self.connect_both(RegionId(from_r), RegionId(to_r), spec),
        }
    }

    fn snap_draft(&self, p: QPoint, h_ext: i64, up: i64, down: i64) -> Option<(u32, QPoint)> {
        let h_sq = (h_ext as i128) * (h_ext as i128);
        let mut best: Option<(u128, u32, QPoint)> = None;
        for (idx, r) in self.regions.iter().enumerate() {
            let proj = match r.kind {
                RegionKind::Waypoint => {
                    let wp = r.vertices[0];
                    let dx = wp.x as i128 - p.x as i128;
                    let h_d2 = match self.mode {
                        NavMode::Ground3D => {
                            let dz = wp.z as i128 - p.z as i128;
                            (dx * dx + dz * dz) as u128
                        }
                        NavMode::TopDown2D => {
                            let dy = wp.y as i128 - p.y as i128;
                            (dx * dx + dy * dy) as u128
                        }
                        NavMode::Platform2D => (dx * dx) as u128,
                    };
                    if h_d2 > h_sq as u128 {
                        None
                    } else if self.mode == NavMode::TopDown2D {
                        Some(wp)
                    } else {
                        let y = wp.y as i64;
                        if y >= p.y as i64 - down && y <= p.y as i64 + up { Some(wp) } else { None }
                    }
                }
                RegionKind::ConvexPolygon => match self.mode {
                    NavMode::Ground3D => closest_point_on_convex_3d(&r.vertices, p, h_ext, up, down),
                    NavMode::TopDown2D => closest_point_on_convex_2d(self.mode, &r.vertices, p).filter(|c| {
                        let dx = c.x as i128 - p.x as i128;
                        let dy = c.y as i128 - p.y as i128;
                        (dx * dx + dy * dy) as u128 <= h_sq as u128
                    }),
                    NavMode::Platform2D => None,
                },
                RegionKind::SurfaceInterval => closest_point_on_surface_interval(r.vertices[0], r.vertices[1], p, h_ext, up, down),
            };
            if let Some(pt) = proj {
                let d2 = dist_sq_qpoint(self.mode, pt, p);
                let rid = idx as u32;
                let better = match best {
                    None => true,
                    Some((bd2, brid, _)) => d2 < bd2 || (d2 == bd2 && rid < brid),
                };
                if better {
                    best = Some((d2, rid, pt));
                }
            }
        }
        best.map(|(_, rid, pt)| (rid, pt))
    }

    /// Finalize, sort canonically, build the spatial BVH and validate the resulting [`NavMesh`].
    pub fn build(self) -> Result<NavMesh, NavError> {
        self.profile.validate(self.mode)?;
        let mut vertices = Vec::new();
        let mut regions = Vec::with_capacity(self.regions.len());
        let mut bounds_q: Option<AabbQ> = None;
        let mut present_areas_mask = 0u32;

        // Group transitions canonically by (from, to, kind, link_id, order_added).
        let mut draft_t = self.transitions;
        draft_t.sort_by_key(|t| (t.from, t.to, t.kind, t.link_id, t.order_added));

        let mut per_region_counts = vec![0u32; self.regions.len()];
        for t in &draft_t {
            per_region_counts[t.from as usize] += 1;
        }

        let mut t_cursor = 0u32;
        for (idx, r) in self.regions.iter().enumerate() {
            let v_start = u32::try_from(vertices.len()).map_err(|_| NavError::Limit)?;
            vertices.extend_from_slice(&r.vertices);
            let t_count = per_region_counts[idx];
            bounds_q = Some(match bounds_q {
                None => r.bounds,
                Some(b) => b.union(r.bounds),
            });
            present_areas_mask |= 1u32 << r.area;
            regions.push(Region {
                id: idx as u32,
                tile: 0,
                kind: r.kind,
                area: r.area,
                vertex_start: v_start,
                vertex_count: r.vertices.len() as u8,
                transition_start: t_cursor,
                transition_count: t_count,
                support: r.support,
                bounds: r.bounds,
            });
            t_cursor = t_cursor.checked_add(t_count).ok_or(NavError::Limit)?;
        }

        let mut transitions = Vec::with_capacity(draft_t.len());
        let mut portals = Vec::new();
        let mut actions = Vec::new();
        let mut shortcut_links = Vec::new();

        for (idx, t) in draft_t.into_iter().enumerate() {
            let tid = u32::try_from(idx).map_err(|_| NavError::Limit)?;
            present_areas_mask |= 1u32 << t.area;
            let (portal_or_action, exit_point, arrival_point) = match t.kind {
                TransitionKind::Portal => {
                    let edge = t.portal.ok_or(NavError::InvalidArgument)?;
                    let p_idx = u32::try_from(portals.len()).map_err(|_| NavError::Limit)?;
                    let mid = QPoint::midpoint_doubled(edge.right, edge.left);
                    portals.push(edge);
                    (p_idx, mid, mid)
                }
                TransitionKind::WaypointEdge => {
                    let to_pos = self.regions[t.to as usize].vertices[0].to_doubled();
                    (u32::MAX, to_pos, to_pos)
                }
                TransitionKind::Link => {
                    let action = t.action.ok_or(NavError::InvalidArgument)?;
                    let a_idx = u32::try_from(actions.len()).map_err(|_| NavError::Limit)?;
                    let exit = action.takeoff.to_doubled();
                    let arrival = action.landing.to_doubled();
                    if exit != arrival {
                        shortcut_links.push(tid);
                    }
                    actions.push(action);
                    (a_idx, exit, arrival)
                }
            };
            transitions.push(Transition {
                id: tid,
                from: t.from,
                to: t.to,
                kind: t.kind,
                portal_or_action,
                exit_point,
                arrival_point,
                area: t.area,
                required_capabilities: t.required_capabilities,
                traversal_cost: t.traversal_cost,
                link_id: t.link_id,
                enabled: t.enabled,
            });
        }

        // Pair reciprocal portals deterministically.
        for i in 0..transitions.len() {
            if transitions[i].kind != TransitionKind::Portal {
                continue;
            }
            let pi = transitions[i].portal_or_action as usize;
            if portals[pi].reciprocal != u32::MAX {
                continue;
            }
            let from_i = transitions[i].from;
            let to_i = transitions[i].to;
            let right_i = portals[pi].right;
            let left_i = portals[pi].left;
            let r_to = &regions[to_i as usize];
            let start = r_to.transition_start as usize;
            let end = start + r_to.transition_count as usize;
            for (offset, tj) in transitions[start..end].iter().enumerate() {
                if tj.kind == TransitionKind::Portal && tj.to == from_i {
                    let pj = tj.portal_or_action as usize;
                    if portals[pj].reciprocal == u32::MAX && portals[pj].left == right_i && portals[pj].right == left_i {
                        let j = start + offset;
                        portals[pi].reciprocal = j as u32;
                        portals[pj].reciprocal = i as u32;
                        break;
                    }
                }
            }
        }

        let spatial = SpatialIndex::build(&regions, self.mode)?;
        let mesh = NavMesh {
            map_id: self.map_id,
            revision: 1,
            mode: self.mode,
            profile: self.profile,
            quantizer: self.quantizer,
            bounds_q,
            vertices: vertices.into_boxed_slice(),
            regions: regions.into_boxed_slice(),
            transitions: transitions.into_boxed_slice(),
            portals: portals.into_boxed_slice(),
            actions: actions.into_boxed_slice(),
            shortcut_links: shortcut_links.into_boxed_slice(),
            present_areas_mask,
            spatial,
        };
        validate_mesh(&mesh)?;
        Ok(mesh)
    }
}

fn validate_area(area: u8) -> Result<(), NavError> {
    if usize::from(area) < MAX_AREAS { Ok(()) } else { Err(NavError::InvalidArgument) }
}

fn find_directed_edge(mode: NavMode, verts: &[QPoint], right: QPoint, left: QPoint) -> Option<u8> {
    let rp = right.plane(mode);
    let lp = left.plane(mode);
    for i in 0..verts.len() {
        let a = verts[i];
        let b = verts[(i + 1) % verts.len()];
        if segment_on_directed_edge_ccw(a.plane(mode), b.plane(mode), rp, lp) {
            if mode.is_3d() && (!point_height_matches_edge(mode, a, b, right) || !point_height_matches_edge(mode, a, b, left)) {
                continue;
            }
            return Some(i as u8);
        }
    }
    None
}

/// Exact height check for 3D portal endpoints lying on edge `[a, b]`.
fn point_height_matches_edge(mode: NavMode, a: QPoint, b: QPoint, p: QPoint) -> bool {
    let ap = a.plane(mode);
    let bp = b.plane(mode);
    let pp = p.plane(mode);
    let dx = bp.0 as i128 - ap.0 as i128;
    let dy = bp.1 as i128 - ap.1 as i128;
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0 {
        return p.y == a.y;
    }
    let t = (pp.0 as i128 - ap.0 as i128) * dx + (pp.1 as i128 - ap.1 as i128) * dy;
    let expected = a.y as i128 + crate::geometry::predicates::div_round_nearest_i128(t * (b.y as i128 - a.y as i128), len_sq);
    expected == p.y as i128
}

/// Find a shared collinear overlapping segment between a CCW edge of `from` and an opposite-directed
/// CCW edge of `to`, with strictly positive plane length and matching 3D endpoint heights.
fn find_shared_edge_overlap(mode: NavMode, from: &[QPoint], to: &[QPoint]) -> Option<(u8, QPoint, QPoint)> {
    for i in 0..from.len() {
        let a = from[i];
        let b = from[(i + 1) % from.len()];
        let ap = a.plane(mode);
        let bp = b.plane(mode);
        let ex = bp.0 as i128 - ap.0 as i128;
        let ey = bp.1 as i128 - ap.1 as i128;
        for j in 0..to.len() {
            let c = to[j];
            let d = to[(j + 1) % to.len()];
            let cp = c.plane(mode);
            let dp = d.plane(mode);
            let fx = dp.0 as i128 - cp.0 as i128;
            let fy = dp.1 as i128 - cp.1 as i128;
            // Edges must be parallel and opposite in direction.
            if ex * fy - ey * fx != 0 || ex * fx + ey * fy >= 0 {
                continue;
            }
            // Collinear check: `c` must lie on the line through `(a, b)`.
            let a64 = (ap.0 as i64, ap.1 as i64);
            let b64 = (bp.0 as i64, bp.1 as i64);
            let c64 = (cp.0 as i64, cp.1 as i64);
            let d64 = (dp.0 as i64, dp.1 as i64);
            if !(on_segment_i64(a64, b64, c64)
                || on_segment_i64(a64, b64, d64)
                || on_segment_i64(c64, d64, a64)
                || on_segment_i64(c64, d64, b64))
            {
                continue;
            }
            // Compute overlap along `a -> b` by dot-product projection onto `(ex, ey)`.
            let proj = |p: QPoint| -> i128 {
                let pp = p.plane(mode);
                (pp.0 as i128 - ap.0 as i128) * ex + (pp.1 as i128 - ap.1 as i128) * ey
            };
            let t_a = 0i128;
            let t_b = ex * ex + ey * ey;
            // `c -> d` points opposite to `a -> b`, so `proj(d) < proj(c)`.
            let t_d = proj(d);
            let t_c = proj(c);
            let lo = t_a.max(t_d);
            let hi = t_b.min(t_c);
            if lo >= hi {
                continue;
            }
            let right = if lo == t_a { a } else { d };
            let left = if hi == t_b { b } else { c };
            if mode.is_3d()
                && (!point_height_matches_edge(mode, c, d, right)
                    || !point_height_matches_edge(mode, c, d, left)
                    || !point_height_matches_edge(mode, a, b, right)
                    || !point_height_matches_edge(mode, a, b, left))
            {
                continue;
            }
            return Some((i as u8, right, left));
        }
    }
    None
}
