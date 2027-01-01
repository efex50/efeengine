//! Flat BVH over link and waypoint-edge segments, used to find the links an obstacle touches.

use crate::graph::mesh::NavMesh;
use crate::graph::region::{ActionKind, ActionRecord, TransitionKind};
use crate::graph::spatial::BvhNode;
use crate::runtime::overlay_geom::{MAX_BVH_STACK, PreparedObstacle, aabb_intersects, clamp_i32};
use crate::units::{AabbQ, NavMode, QPoint};

const LINK_LEAF_SIZE: usize = 4;
/// Straight pieces that stand for the curve of a jump.
const ARC_SEGMENTS: usize = 12;

impl PreparedObstacle {
    /// Collect candidate link/waypoint-edge transition indices via `link_index`.
    pub(crate) fn collect_links(&self, index: &LinkIndex, out: &mut Vec<u32>) {
        out.clear();
        if index.nodes.is_empty() {
            return;
        }
        let mut stack = [0u32; MAX_BVH_STACK];
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let node = index.nodes[stack[sp] as usize];
            if !aabb_intersects(self.mode, self.query_aabb, node.bounds) {
                continue;
            }
            if node.is_leaf() {
                let start = node.left_or_start as usize;
                let end = start + node.count as usize;
                for &entry_idx in &index.order[start..end] {
                    let item = index.items[entry_idx as usize];
                    if self.touches_segment(item.a, item.b) {
                        out.push(item.tid);
                    }
                }
            } else if sp + 2 <= MAX_BVH_STACK {
                let left = node.left_or_start;
                stack[sp] = left + 1;
                stack[sp + 1] = left;
                sp += 2;
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct LinkItem {
    tid: u32,
    a: QPoint,
    b: QPoint,
    bounds: AabbQ,
}

impl LinkItem {
    /// `body_q`: height of the body above the line, for the vertical extent in 3D.
    fn new(tid: u32, a: QPoint, b: QPoint, body_q: i64) -> Self {
        let min = QPoint::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z));
        let max = QPoint::new(a.x.max(b.x), clamp_i32(i64::from(a.y.max(b.y)) + body_q), a.z.max(b.z));
        Self { tid, a, b, bounds: AabbQ { min, max } }
    }
}

/// The flight of a side-view jump as a chain of feet positions, so that an obstacle hanging above the
/// straight line closes the jump too. `None`: no flight (or straight up), use the line.
fn flight_arc(mesh: &NavMesh, act: &ActionRecord) -> Option<[QPoint; ARC_SEGMENTS + 1]> {
    if mesh.mode() != NavMode::Platform2D || act.kind != ActionKind::Jump {
        return None;
    }
    let velocity = act.initial_velocity?.as_two()?;
    let (dx, dy) = (f64::from(act.landing.x) - f64::from(act.takeoff.x), f64::from(act.landing.y) - f64::from(act.takeoff.y));
    let qpu = f64::from(mesh.quantizer().quanta_per_unit());
    let (vx, vy) = (f64::from(velocity.x) * qpu, f64::from(velocity.y) * qpu);
    // The horizontal speed is constant, so the flight time follows from the distance.
    let time = dx / vx;
    let rise = vy * time;
    if !time.is_finite() || time <= 0.0 || !rise.is_finite() || rise <= dy {
        return None;
    }
    Some(std::array::from_fn(|i| {
        let t = i as f64 / ARC_SEGMENTS as f64;
        let y = f64::from(act.takeoff.y) + rise * t - (rise - dy) * t * t;
        QPoint::new((f64::from(act.takeoff.x) + dx * t).round() as i32, clamp_i32(y.round() as i64), 0)
    }))
}

/// Lazy flat BVH over `Link` and `WaypointEdge` segments so moving one obstacle only inspects
/// nearby links instead of scanning the entire transition table.
#[derive(Clone, Debug, Default)]
pub(crate) struct LinkIndex {
    nodes: Box<[BvhNode]>,
    order: Box<[u32]>,
    items: Box<[LinkItem]>,
}

impl LinkIndex {
    pub(crate) fn build(mesh: &NavMesh) -> Self {
        let mode = mesh.mode();
        let agent_h_q = if mode == NavMode::Ground3D {
            (f64::from(mesh.profile().height) * f64::from(mesh.quantizer().quanta_per_unit())).ceil().max(0.0) as i64
        } else {
            0
        };
        let mut items = Vec::new();
        for t in mesh.transitions() {
            let (a, b) = match t.kind {
                TransitionKind::Link => {
                    let act = mesh.actions()[t.portal_or_action as usize];
                    if let Some(arc) = flight_arc(mesh, &act) {
                        items.extend(arc.windows(2).map(|w| LinkItem::new(t.id, w[0], w[1], 0)));
                        continue;
                    }
                    (act.takeoff, act.landing)
                }
                TransitionKind::WaypointEdge => {
                    (mesh.region_vertices(&mesh.regions()[t.from as usize])[0], mesh.region_vertices(&mesh.regions()[t.to as usize])[0])
                }
                TransitionKind::Portal => continue,
            };
            items.push(LinkItem::new(t.id, a, b, agent_h_q));
        }
        if items.is_empty() {
            return Self::default();
        }
        let count = items.len();
        let mut order: Vec<u32> = (0..count as u32).collect();
        let mut nodes = Vec::with_capacity(count * 2);
        nodes.push(BvhNode { bounds: items[0].bounds, left_or_start: 0, count: 0 });
        build_link_subtree(&items, mode, &mut order, 0, count, &mut nodes, 0);
        Self { nodes: nodes.into_boxed_slice(), order: order.into_boxed_slice(), items: items.into_boxed_slice() }
    }
}

fn build_link_subtree(
    items: &[LinkItem],
    mode: NavMode,
    order: &mut [u32],
    start: usize,
    end: usize,
    nodes: &mut Vec<BvhNode>,
    slot: usize,
) {
    let slice = &mut order[start..end];
    let mut bounds = items[slice[0] as usize].bounds;
    let first_c = bounds.center_doubled();
    let (mut c_min, mut c_max) = (first_c, first_c);
    for &idx in &slice[1..] {
        let b = items[idx as usize].bounds;
        bounds = bounds.union(b);
        let c = b.center_doubled();
        c_min.x = c_min.x.min(c.x);
        c_min.y = c_min.y.min(c.y);
        c_min.z = c_min.z.min(c.z);
        c_max.x = c_max.x.max(c.x);
        c_max.y = c_max.y.max(c.y);
        c_max.z = c_max.z.max(c.z);
    }
    let count = slice.len();
    if count <= LINK_LEAF_SIZE {
        nodes[slot] = BvhNode { bounds, left_or_start: start as u32, count: count as u32 };
        return;
    }
    let span_x = (c_max.x as i128 - c_min.x as i128) as u128;
    let span_y = (c_max.y as i128 - c_min.y as i128) as u128;
    let span_z = if mode.is_3d() { (c_max.z as i128 - c_min.z as i128) as u128 } else { 0 };
    let axis = if span_x >= span_y && span_x >= span_z {
        0
    } else if span_y >= span_z {
        1
    } else {
        2
    };
    slice.sort_by_key(|&idx| {
        let it = items[idx as usize];
        let c = it.bounds.center_doubled();
        let coord = match axis {
            0 => c.x,
            1 => c.y,
            _ => c.z,
        };
        (coord, it.tid)
    });
    let left_idx = nodes.len() as u32;
    nodes.push(BvhNode { bounds, left_or_start: 0, count: 0 });
    nodes.push(BvhNode { bounds, left_or_start: 0, count: 0 });
    let mid = start + count / 2;
    build_link_subtree(items, mode, order, start, mid, nodes, left_idx as usize);
    build_link_subtree(items, mode, order, mid, end, nodes, left_idx as usize + 1);
    nodes[slot] = BvhNode { bounds, left_or_start: left_idx, count: 0 };
}
