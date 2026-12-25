//! The `Parent` traversal both transform dimensions share, and the `Children` lists built from
//! their edges. Knows nothing about matrices.

use hecs::Entity;

use crate::engine::components::Children;
use crate::engine::schedule::ParCtx;

/// `(parent, child)`.
pub(super) type Edge = (Entity, Entity);

/// The index of every node's parent in `nodes`, which are `(entity, _, Parent)` sorted by entity
/// id. A stale parent, or one that is not among the nodes, is `None`.
pub(super) fn parent_indices<L>(nodes: &[(Entity, L, Option<Entity>)]) -> Vec<Option<usize>> {
    // Sorted by id, so no map is built: hashing every entity each frame cost more than the few
    // searches a hierarchy needs.
    let index = |e: Entity| nodes.binary_search_by_key(&e.id(), |n| n.0.id()).ok().filter(|&i| nodes[i].0 == e);
    nodes.iter().map(|(_, _, p)| p.and_then(index)).collect()
}

/// Visit every node after its parent, calling `visit(node, parent)`. A cycle is broken by
/// clearing the parent of the node the walk meets first (starting from the lowest index).
/// Iterative, so a deep chain cannot overflow the stack. Returns whether a cycle was broken.
pub(super) fn walk(parent: &mut [Option<usize>], mut visit: impl FnMut(usize, Option<usize>)) -> bool {
    // 0 = new, 1 = on the current walk, 2 = done
    let mut state = vec![0u8; parent.len()];
    let mut cycle = false;
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..parent.len() {
        if state[start] == 2 {
            continue;
        }
        stack.clear();
        let mut cur = Some(start);
        while let Some(i) = cur {
            match state[i] {
                2 => break,
                1 => {
                    // back on this walk: a cycle. `i` becomes a root, so it must be resolved
                    // first: move it to the top of the stack.
                    parent[i] = None;
                    cycle = true;
                    if let Some(pos) = stack.iter().position(|&n| n == i) {
                        stack.remove(pos);
                        stack.push(i);
                    }
                    break;
                }
                _ => {
                    state[i] = 1;
                    stack.push(i);
                    cur = parent[i];
                }
            }
        }
        // resolve from the top of the chain down
        while let Some(i) = stack.pop() {
            visit(i, parent[i]);
            state[i] = 2;
        }
    }
    cycle
}

/// Combine the edges of both dimensions. Each child has one `Parent`, so duplicates are exact.
/// Each dimension is acyclic on its own, but a `Parent` loop through 2D-only and 3D-only entities
/// is a cycle only in the union: it is broken here so `Children` never describes one. Returns
/// whether that happened.
pub(super) fn merge(edges: &mut Vec<Edge>) -> bool {
    edges.sort_unstable_by_key(|(_, c)| c.id());
    edges.dedup();
    let mut nodes: Vec<Entity> = edges.iter().flat_map(|&(p, c)| [p, c]).collect();
    nodes.sort_unstable_by_key(|e| e.id());
    nodes.dedup();
    let index = |e: Entity| nodes.binary_search_by_key(&e.id(), |n| n.id()).ok();
    let mut parent: Vec<Option<usize>> = vec![None; nodes.len()];
    for &(p, c) in edges.iter() {
        if let Some(i) = index(c) {
            parent[i] = index(p);
        }
    }
    let cycle = walk(&mut parent, |_, _| {});
    if cycle {
        edges.retain(|&(_, c)| index(c).is_some_and(|i| parent[i].is_some()));
    }
    cycle
}

/// Make every `Children` match `edges`: write the changed lists, insert missing ones, remove the
/// emptied ones.
pub(super) fn write_children(cx: &ParCtx<'_>, edges: &mut [Edge]) {
    edges.sort_unstable_by_key(|(p, c)| (p.id(), c.id()));
    let is_parent = |e: Entity| edges.binary_search_by_key(&e.id(), |(p, _)| p.id()).is_ok_and(|i| edges[i].0 == e);
    let stale: Vec<Entity> = cx.query::<(Entity, &Children)>().iter().filter(|(e, _)| !is_parent(*e)).map(|(e, _)| e).collect();
    for e in stale {
        cx.commands().remove::<Children>(e);
    }
    for group in edges.chunk_by(|a, b| a.0 == b.0) {
        let p = group[0].0;
        let kids = group.iter().map(|&(_, c)| c);
        match cx.query_one::<&mut Children>(p).get() {
            Ok(c) => {
                if !c.entities().iter().copied().eq(kids.clone()) {
                    c.set(kids.collect());
                }
            }
            Err(_) => cx.commands().insert(p, Children::new(kids.collect())),
        }
    }
}
