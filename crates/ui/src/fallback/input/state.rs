//! Interaction state, drag targets and hit testing for the fallback UI backend.

use std::collections::{HashMap, HashSet};

use efeengine_core::input::{KeyCode, Modifiers};

use super::super::model::{LRect, Model, VNode};
use crate::id::WidgetId;
use crate::node::NodeKind;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Drag {
    Slider(WidgetId),
    /// Scrollbar thumb: the node and where inside the thumb the pointer grabbed it.
    Thumb(WidgetId, f32),
    Select(WidgetId),
}

#[derive(Default)]
pub struct Interaction {
    /// Pointer position, logical px.
    pub pointer: Option<(f32, f32)>,
    /// The interactive widget under the pointer (enabled ones).
    pub hovered: Option<WidgetId>,
    /// The topmost interactive widget under the pointer, enabled or not.
    pub target: Option<WidgetId>,
    /// The pointer is over a blocking node.
    pub over: bool,
    pub(super) path: Vec<WidgetId>,
    pub(super) hover_set: HashSet<WidgetId>,
    pub pressed: Option<WidgetId>,
    pub focus: Option<WidgetId>,
    /// Focus came from the keyboard (draw the focus ring on buttons and checkboxes).
    pub focus_visible: bool,
    pub drag: Option<Drag>,
    pub scroll: HashMap<WidgetId, (f32, f32)>,
    /// Scroll nodes with `follow_end` as of the last sync.
    pub following: HashSet<WidgetId>,
    /// Followers that are at the end and stick to it as content grows (a user scroll away from
    /// the end removes the node until it is scrolled back to the end).
    pub pinned: HashSet<WidgetId>,
    pub mods: Modifiers,
    pub(super) buttons: u8,
    /// Physical keys whose press the UI used (their release is used too).
    pub(super) held: HashSet<KeyCode>,
}

impl Interaction {
    pub fn retain(&mut self, m: &Model) {
        let alive = |id: &WidgetId| m.find(*id).is_some();
        self.hover_set.retain(&alive);
        self.scroll.retain(|id, _| alive(id));
        self.following.retain(&alive);
        self.pinned.retain(&alive);
        if self.pressed.is_some_and(|i| !alive(&i)) {
            self.pressed = None;
        }
        if self.hovered.is_some_and(|i| !alive(&i)) {
            self.hovered = None;
        }
        if self.target.is_some_and(|i| !alive(&i)) {
            self.target = None;
        }
        if self.drag.is_some_and(|d| !alive(&drag_id(d))) {
            self.drag = None;
        }
    }

    /// Follows the end of every pinned scroll node (content may have grown or the node resized).
    pub fn clamp_scroll(&mut self, m: &Model) {
        for id in &self.pinned {
            self.scroll.entry(*id).or_default();
        }
        for (id, off) in self.scroll.iter_mut() {
            if let Some(n) = m.find(*id) {
                off.0 = off.0.clamp(0.0, (n.content.0 - n.rect.w).max(0.0));
                off.1 = off.1.clamp(0.0, (n.content.1 - n.rect.h).max(0.0));
                if self.pinned.contains(id) {
                    off.1 = (n.content.1 - n.rect.h).max(0.0);
                }
            }
        }
    }
}

fn drag_id(d: Drag) -> WidgetId {
    match d {
        Drag::Slider(i) | Drag::Thumb(i, _) | Drag::Select(i) => i,
    }
}

pub(super) fn interactive(n: &VNode) -> bool {
    matches!(
        n.kind,
        NodeKind::Button { .. }
            | NodeKind::Checkbox { .. }
            | NodeKind::Slider { .. }
            | NodeKind::TextInput { .. }
            | NodeKind::GpuView { pointer: true, .. }
    )
}

/// The chain of nodes (outer to inner) under `p` on the topmost branch; empty when none.
pub(super) fn hit_node(
    n: &VNode,
    origin: (f32, f32),
    clip: Option<LRect>,
    scroll: &HashMap<WidgetId, (f32, f32)>,
    p: (f32, f32),
    path: &mut Vec<WidgetId>,
) -> bool {
    let r = n.rect.offset(origin.0, origin.1);
    let vis = clip.map_or(r, |c| c.intersect(&r));
    let is_scroll = matches!(n.kind, NodeKind::Scroll { .. });
    if is_scroll && !vis.contains(p) {
        return false;
    }
    let (child_origin, child_clip) = if is_scroll {
        let off = scroll.get(&n.id).copied().unwrap_or((0.0, 0.0));
        ((r.x - off.0, r.y - off.1), Some(vis))
    } else {
        ((r.x, r.y), clip)
    };
    path.push(n.id);
    let at = LRect { x: p.0 - child_origin.0, y: p.1 - child_origin.1, w: 0.0, h: 0.0 };
    for c in n.children_in(Some(at)).iter().rev() {
        if hit_node(c, child_origin, child_clip, scroll, p, path) {
            return true;
        }
    }
    if n.blocking && vis.contains(p) {
        return true;
    }
    path.pop();
    false
}
