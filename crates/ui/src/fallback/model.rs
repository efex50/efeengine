//! The backend's owned copy of the tree: styles resolved against the theme for every
//! interaction state, text properties inherited like CSS, layout results filled in later.
//! Rebuilt from the `UiTree` whenever the journal is not empty (the tree stays the source of
//! truth); interaction state (hover, focus, scroll offsets, editors) lives outside, keyed by
//! `WidgetId`, so it survives rebuilds.

use std::collections::HashMap;

use crate::id::WidgetId;
use crate::node::{Layer, NodeKind};
use crate::style::{Border, Style};
use crate::theme::WidgetState;
use crate::tree::UiTree;

/// Index into [`VNode::styles`].
pub const NORMAL: usize = 0;
pub const HOVERED: usize = 1;
pub const PRESSED: usize = 2;
pub const FOCUSED: usize = 3;
pub const DISABLED: usize = 4;

/// A rectangle in logical px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LRect {
    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }

    pub fn intersect(&self, o: &LRect) -> LRect {
        let (x0, y0) = (self.x.max(o.x), self.y.max(o.y));
        let (x1, y1) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        LRect { x: x0, y: y0, w: (x1 - x0).max(0.0), h: (y1 - y0).max(0.0) }
    }

    pub fn union(&self, o: &LRect) -> LRect {
        let (x0, y0) = (self.x.min(o.x), self.y.min(o.y));
        let (x1, y1) = ((self.x + self.w).max(o.x + o.w), (self.y + self.h).max(o.y + o.h));
        LRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }

    pub fn offset(&self, dx: f32, dy: f32) -> LRect {
        LRect { x: self.x + dx, y: self.y + dy, ..*self }
    }
}

pub struct VNode {
    pub id: WidgetId,
    pub kind: NodeKind,
    /// Resolved styles: normal, hovered (hovered), pressed (hovered + pressed), focused, disabled.
    pub styles: [Style; 5],
    /// Effectively enabled (own flag and ancestors').
    pub enabled: bool,
    /// Takes pointer events (everything inside a layer except a Container or Text without
    /// background and border).
    pub blocking: bool,
    pub hover_signals: bool,
    pub children: Vec<VNode>,
    /// Layout result: position relative to the parent's top-left corner, size; logical px.
    pub rect: LRect,
    /// Size of the children's extent (scrollable content), logical px, relative to the node.
    pub content: (f32, f32),
    /// Everything the node and its descendants can paint or be hit in, relative to the node's
    /// top-left corner (a `Scroll` clips, so it is its own box).
    pub ext: LRect,
    /// The axis along which the children's extents only move forwards, if any: the visible ones
    /// of a long list are then found by binary search.
    pub order: Option<Axis>,
    pub(crate) tn: Option<taffy::NodeId>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Axis {
    X,
    Y,
}

pub struct VLayer {
    pub layer: Layer,
    pub root: VNode,
}

#[derive(Default)]
pub struct Model {
    /// Ordered by z (lowest first, drawn first).
    pub layers: Vec<VLayer>,
    /// Where each node is: the layer, then the child index at every level.
    index: HashMap<WidgetId, Vec<u32>>,
}

impl Model {
    /// The layers shown in `window`.
    pub fn build(tree: &UiTree, window: u32) -> Model {
        let mut layers = Vec::new();
        for root in tree.layers_in(window) {
            if !tree.is_shown(root) {
                continue;
            }
            let Some(layer) = tree.get(root).and_then(|n| n.layer().copied()) else { continue };
            if let Some(mut node) = build_node(tree, root, None) {
                if layer.modal {
                    node.blocking = true;
                }
                layers.push(VLayer { layer, root: node });
            }
        }
        let mut index = HashMap::new();
        for (i, l) in layers.iter().enumerate() {
            index_node(&l.root, &mut vec![i as u32], &mut index);
        }
        Model { layers, index }
    }

    /// The nodes from the layer root down to `id` (the node itself last); empty when not shown.
    pub fn chain(&self, id: WidgetId) -> Vec<&VNode> {
        let Some(path) = self.index.get(&id) else { return Vec::new() };
        let mut out = Vec::with_capacity(path.len());
        let mut n = &self.layers[path[0] as usize].root;
        out.push(n);
        for &i in &path[1..] {
            n = &n.children[i as usize];
            out.push(n);
        }
        out
    }

    pub fn find(&self, id: WidgetId) -> Option<&VNode> {
        let path = self.index.get(&id)?;
        let root = &self.layers[path[0] as usize].root;
        Some(path[1..].iter().fold(root, |n, &i| &n.children[i as usize]))
    }

    pub fn find_mut(&mut self, id: WidgetId) -> Option<&mut VNode> {
        let path = self.index.get(&id)?;
        let root = &mut self.layers[path[0] as usize].root;
        Some(path[1..].iter().fold(root, |n, &i| &mut n.children[i as usize]))
    }

    pub fn modal(&self) -> bool {
        self.layers.iter().any(|l| l.layer.modal)
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Focusable nodes in tree order (layers by z, then depth first): enabled buttons,
    /// checkboxes, sliders and text inputs. Inside a modal layer only that layer counts.
    pub fn focusable(&self) -> Vec<WidgetId> {
        fn walk(n: &VNode, out: &mut Vec<WidgetId>) {
            if n.enabled
                && matches!(
                    n.kind,
                    NodeKind::Button { .. } | NodeKind::Checkbox { .. } | NodeKind::Slider { .. } | NodeKind::TextInput { .. }
                )
            {
                out.push(n.id);
            }
            for c in &n.children {
                walk(c, out);
            }
        }
        let top_modal = self.layers.iter().rposition(|l| l.layer.modal).unwrap_or(0);
        let mut out = Vec::new();
        for l in &self.layers[top_modal.min(self.layers.len())..] {
            walk(&l.root, &mut out);
        }
        out
    }
}

impl VNode {
    /// The children that can reach into `clip` (given relative to this node's children origin);
    /// all of them when they are not ordered along an axis.
    pub fn children_in(&self, clip: Option<LRect>) -> &[VNode] {
        let (Some(c), Some(axis)) = (clip, self.order) else { return &self.children };
        let span = |n: &VNode| match axis {
            Axis::X => (n.rect.x + n.ext.x, n.rect.x + n.ext.x + n.ext.w),
            Axis::Y => (n.rect.y + n.ext.y, n.rect.y + n.ext.y + n.ext.h),
        };
        let (from, to) = match axis {
            Axis::X => (c.x, c.x + c.w),
            Axis::Y => (c.y, c.y + c.h),
        };
        let lo = self.children.partition_point(|n| span(n).1 <= from);
        let hi = self.children.partition_point(|n| span(n).0 <= to);
        &self.children[lo..hi.max(lo)]
    }

    pub fn style(&self) -> &Style {
        &self.styles[NORMAL]
    }
}

fn index_node(n: &VNode, path: &mut Vec<u32>, out: &mut HashMap<WidgetId, Vec<u32>>) {
    out.insert(n.id, path.clone());
    for (i, c) in n.children.iter().enumerate() {
        path.push(i as u32);
        index_node(c, path, out);
        path.pop();
    }
}

fn has_look(s: &Style) -> bool {
    s.background.is_some_and(|c| c.a > 0.0) || s.border.is_some_and(|Border { width, .. }| width > 0.0) || s.nine_slice.is_some()
}

/// CSS inherits `color`, `font-*` and `text-align` from the parent; so does the backend, per
/// state (a hovered parent passes its hover colour on).
fn inherit(styles: &mut [Style; 5], parent: &[Style; 5]) {
    for (s, p) in styles.iter_mut().zip(parent) {
        s.text_color = s.text_color.or(p.text_color);
        s.font_size = s.font_size.or(p.font_size);
        s.font = s.font.or(p.font);
        s.bold = s.bold.or(p.bold);
        s.text_align = s.text_align.or(p.text_align);
    }
}

fn build_node(tree: &UiTree, id: WidgetId, parent: Option<&[Style; 5]>) -> Option<VNode> {
    let node = tree.get(id)?;
    let st = |hovered, pressed, focused| WidgetState { hovered, pressed, focused, disabled: false };
    let mut styles = [
        tree.resolve(id, st(false, false, false))?,
        tree.resolve(id, st(true, false, false))?,
        tree.resolve(id, st(true, true, false))?,
        tree.resolve(id, st(false, false, true))?,
        tree.resolve(id, WidgetState { disabled: true, ..Default::default() })?,
    ];
    if let Some(p) = parent {
        inherit(&mut styles, p);
    }
    let kind = node.kind().clone();
    let blocking = !matches!(kind, NodeKind::Container | NodeKind::Text { .. }) || has_look(&styles[NORMAL]);
    let children = tree
        .children(id)
        .iter()
        .filter(|c| tree.visible(**c).unwrap_or(false))
        .filter_map(|c| build_node(tree, *c, Some(&styles)))
        .collect();
    Some(VNode {
        id,
        kind,
        styles,
        enabled: tree.is_enabled(id),
        blocking,
        hover_signals: node.hover_signals(),
        children,
        rect: LRect::default(),
        content: (0.0, 0.0),
        ext: LRect::default(),
        order: None,
        tn: None,
    })
}
