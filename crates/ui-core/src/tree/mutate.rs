//! Creation, removal, moves, setters, theme/fonts and bindings for [`UiTree`].

use std::collections::HashSet;
use std::ops::RangeInclusive;
use std::sync::Arc;

use smallvec::SmallVec;

use super::node_ref::{NodeRef, StyleMut};
use super::store::{FontData, PendingBind, Slot, TreeError, UiTree};
use crate::bindings::{Bind, BindTarget, BoundValue, Erased, TextSrc};
use crate::id::WidgetId;
use crate::journal::UiChange;
use crate::node::{ClassId, ImageFit, ImageId, Layer, Node, NodeKind, clamp_slider};
use crate::signal::UiValue;
use crate::style::{Direction, FontId, Style};
use crate::theme::{Theme, WidgetState};

impl UiTree {
    // ----- creation --------------------------------------------------------------------------

    fn alloc(&mut self, mut node: Node) -> WidgetId {
        self.len += 1;
        node.seq = self.next_seq;
        self.next_seq += 1;
        if let Some(i) = self.free.pop() {
            let slot = &mut self.slots[i as usize];
            slot.node = Some(node);
            WidgetId { index: i, generation: slot.generation }
        } else {
            self.slots.push(Slot { generation: 0, node: Some(node) });
            WidgetId { index: self.slots.len() as u32 - 1, generation: 0 }
        }
    }

    /// Creates (or updates) the layer `name`: a root container with key `name`. An existing
    /// layer of that name keeps its id and children and gets the new `Layer` data.
    pub fn layer(&mut self, name: &str, layer: Layer) -> WidgetId {
        if let Some(id) = self.find(name) {
            if self.get(id).is_some_and(|n| n.layer.is_some()) {
                self.set_layer(id, layer);
                return id;
            }
            panic!("UiTree::layer: key `{name}` is used by a node that is not a layer");
        }
        let mut node = Node::new(NodeKind::Container, None, self.owner.clone());
        node.layer = Some(layer);
        let id = self.alloc(node);
        self.set_key(id, name).expect("key checked free");
        self.fresh.insert(id);
        self.journal.push(UiChange::Created(id));
        id
    }

    /// Creates (or updates) the layer `name` and shows it in `window` (`Layer::window`). The
    /// window may be opened later: the layer simply has no UI until it exists.
    pub fn layer_in(&mut self, window: impl Into<u32>, name: &str, layer: Layer) -> WidgetId {
        self.layer(name, layer.window(window))
    }

    /// Changes the `Layer` data of a layer root.
    pub fn set_layer(&mut self, id: WidgetId, layer: Layer) -> bool {
        match self.get_mut(id) {
            Some(n) if n.layer.is_some() => {
                if n.layer != Some(layer) {
                    n.layer = Some(layer);
                    self.push(UiChange::Layer(id));
                }
                true
            }
            _ => false,
        }
    }

    pub fn layer_data(&self, id: WidgetId) -> Option<Layer> {
        self.get(id)?.layer
    }

    /// Creates a child of `parent` (appended). One `Created` journal entry.
    pub fn try_create(&mut self, parent: WidgetId, kind: NodeKind) -> Result<WidgetId, TreeError> {
        if !self.contains(parent) {
            return Err(TreeError::Stale);
        }
        let id = self.alloc(Node::new(kind, Some(parent), self.owner.clone()));
        self.get_mut(parent).expect("checked").children.push(id);
        self.fresh.insert(id);
        self.journal.push(UiChange::Created(id));
        Ok(id)
    }

    /// Like [`try_create`](Self::try_create), returning a builder handle. Panics if `parent` is
    /// stale (a bug in the calling code).
    pub fn create(&mut self, parent: WidgetId, kind: NodeKind) -> NodeRef<'_> {
        let id = self.try_create(parent, kind).expect("UiTree::create: stale parent id");
        NodeRef { tree: self, id }
    }

    /// A handle for an existing node, to use the chained setters.
    pub fn node(&mut self, id: WidgetId) -> Option<NodeRef<'_>> {
        self.contains(id).then_some(NodeRef { tree: self, id })
    }

    pub fn container(&mut self, parent: WidgetId) -> NodeRef<'_> {
        self.create(parent, NodeKind::Container)
    }

    pub fn row(&mut self, parent: WidgetId) -> NodeRef<'_> {
        self.create(parent, NodeKind::Container).direction(Direction::Row)
    }

    pub fn column(&mut self, parent: WidgetId) -> NodeRef<'_> {
        self.create(parent, NodeKind::Container).direction(Direction::Column)
    }

    pub fn scroll(&mut self, parent: WidgetId) -> NodeRef<'_> {
        self.create(parent, NodeKind::Scroll { follow_end: false })
    }

    /// A text node; `text` is a `&str`, `String` or a [`Bind<String>`].
    pub fn text(&mut self, parent: WidgetId, text: impl Into<TextSrc>) -> NodeRef<'_> {
        let (initial, bind) = text.into().split();
        let id = self.try_create(parent, NodeKind::Text { text: initial }).expect("UiTree::text: stale parent id");
        if let Some(b) = bind {
            self.bind_text(id, b);
        }
        NodeRef { tree: self, id }
    }

    /// A GPU view drawn by the painter registered under `painter` (API.md section 17).
    pub fn gpu_view(&mut self, parent: WidgetId, painter: &str) -> NodeRef<'_> {
        self.create(parent, NodeKind::gpu_view(painter))
    }

    pub fn image(&mut self, parent: WidgetId, texture: ImageId, fit: ImageFit) -> NodeRef<'_> {
        self.create(parent, NodeKind::Image { texture, fit })
    }

    pub fn button(&mut self, parent: WidgetId, label: impl Into<TextSrc>) -> NodeRef<'_> {
        let (initial, bind) = label.into().split();
        let id = self.try_create(parent, NodeKind::Button { label: initial }).expect("UiTree::button: stale parent id");
        if let Some(b) = bind {
            self.bind_text(id, b);
        }
        NodeRef { tree: self, id }
    }

    pub fn checkbox(&mut self, parent: WidgetId, label: impl Into<String>, checked: bool) -> NodeRef<'_> {
        self.create(parent, NodeKind::Checkbox { label: label.into(), checked })
    }

    pub fn slider(&mut self, parent: WidgetId, range: RangeInclusive<f32>, value: f32) -> NodeRef<'_> {
        self.create(parent, NodeKind::slider(*range.start(), *range.end(), value))
    }

    pub fn text_input(&mut self, parent: WidgetId, value: impl Into<String>) -> NodeRef<'_> {
        self.create(parent, NodeKind::text_input(value))
    }

    // ----- removal and moves -----------------------------------------------------------------

    /// Removes a node and its subtree. Returns `false` for a stale id.
    pub fn remove(&mut self, id: WidgetId) -> bool {
        if !self.contains(id) {
            return false;
        }
        let mut order = self.subtree(id);
        order.reverse(); // children before parents
        let gone: HashSet<WidgetId> = order.iter().copied().collect();
        // Detach from the parent.
        if let Some(p) = self.get(id).and_then(|n| n.parent)
            && let Some(pn) = self.get_mut(p)
        {
            pn.children.retain(|c| *c != id);
        }
        // Drop journal entries about removed nodes (or moved under them).
        let created_now: HashSet<WidgetId> = gone.iter().copied().filter(|i| self.fresh.contains(i)).collect();
        self.journal.retain(|c| {
            let about = c.widget().is_some_and(|w| gone.contains(&w));
            let under = matches!(c, UiChange::Moved { parent, .. } if gone.contains(parent));
            !(about || under)
        });
        for &n in &order {
            let slot = &mut self.slots[n.index as usize];
            let node = slot.node.take().expect("subtree node alive");
            slot.generation = slot.generation.wrapping_add(1);
            self.free.push(n.index);
            self.len -= 1;
            if let Some(k) = node.key {
                self.keys.remove(&k);
            }
            self.fresh.remove(&n);
            self.removed_log.push(n);
            if !created_now.contains(&n) {
                self.journal.push(UiChange::Removed(n));
            }
        }
        true
    }

    /// Moves `id` under `parent` at `index` (clamped to the end). Fails for stale ids, layer
    /// roots and moves into the node's own subtree. No entry if nothing changes.
    pub fn move_to(&mut self, id: WidgetId, parent: WidgetId, index: usize) -> Result<(), TreeError> {
        let node = self.get(id).ok_or(TreeError::Stale)?;
        if !self.contains(parent) {
            return Err(TreeError::Stale);
        }
        if node.layer.is_some() {
            return Err(TreeError::LayerRoot);
        }
        // `parent` must not be inside id's subtree.
        let mut cur = Some(parent);
        while let Some(c) = cur {
            if c == id {
                return Err(TreeError::Cycle);
            }
            cur = self.get(c).and_then(|n| n.parent);
        }
        let old_parent = node.parent.expect("non-layer node has a parent");
        let old_index = self.get(old_parent).and_then(|p| p.children.iter().position(|c| *c == id)).expect("child listed");
        self.get_mut(old_parent).expect("alive").children.remove(old_index);
        let new_children = &mut self.get_mut(parent).expect("alive").children;
        let index = index.min(new_children.len());
        new_children.insert(index, id);
        self.get_mut(id).expect("alive").parent = Some(parent);
        if old_parent != parent || old_index != index {
            self.push(UiChange::Moved { id, parent, index: index as u32 });
        }
        Ok(())
    }

    // ----- setters (one journal entry each, none if nothing changes) -------------------------

    /// Sets the text of a `Text`, the label of a `Button` / `Checkbox` or the value of a
    /// `TextInput`. Returns `false` if the node has no text.
    pub fn set_text(&mut self, id: WidgetId, text: impl Into<String>) -> bool {
        let text = text.into();
        let Some(node) = self.get_mut(id) else { return false };
        let slot = match &mut node.kind {
            NodeKind::Text { text } => text,
            NodeKind::Button { label } | NodeKind::Checkbox { label, .. } => label,
            NodeKind::TextInput { .. } => return self.set_value(id, UiValue::Text(text)),
            _ => return false,
        };
        if *slot != text {
            *slot = text;
            self.push(UiChange::Kind(id));
        }
        true
    }

    /// Sets the value of a `Checkbox` (`Bool`), `Slider` (`F32`, clamped) or `TextInput`
    /// (`Text`, cut to `max_len`). Returns `false` if the type does not fit the node.
    pub fn set_value(&mut self, id: WidgetId, value: impl Into<UiValue>) -> bool {
        let Some(node) = self.get_mut(id) else { return false };
        match sanitize(&node.kind, value.into()) {
            Some(v) => {
                if apply_value(&mut node.kind, v) {
                    self.push(UiChange::Kind(id));
                }
                true
            }
            None => false,
        }
    }

    /// Writes a value reported by a backend into the node WITHOUT a journal entry (the backend
    /// already shows it). Returns the sanitized value, or `None` if it does not fit the node.
    /// Used by the UI plugin before game systems run.
    pub fn write_back(&mut self, id: WidgetId, value: UiValue) -> Option<UiValue> {
        let node = self.get_mut(id)?;
        // A read-only input never takes a value from the user (the program may still set it).
        if matches!(node.kind, NodeKind::TextInput { read_only: true, .. }) {
            return None;
        }
        let v = sanitize(&node.kind, value)?;
        apply_value(&mut node.kind, v.clone());
        Some(v)
    }

    /// Replaces the kind data. The node kind (`KindTag`) must stay the same (a different kind
    /// means remove and create).
    pub fn set_kind(&mut self, id: WidgetId, mut kind: NodeKind) -> Result<(), TreeError> {
        kind.normalize();
        let node = self.get_mut(id).ok_or(TreeError::Stale)?;
        if node.kind.tag() != kind.tag() {
            return Err(TreeError::KindMismatch);
        }
        if node.kind != kind {
            node.kind = kind;
            self.push(UiChange::Kind(id));
        }
        Ok(())
    }

    /// Changes the texture of an `Image` (fit unchanged).
    pub fn set_image(&mut self, id: WidgetId, texture: ImageId) -> bool {
        let Some(node) = self.get_mut(id) else { return false };
        let NodeKind::Image { texture: t, .. } = &mut node.kind else { return false };
        if *t != texture {
            *t = texture;
            self.push(UiChange::Kind(id));
        }
        true
    }

    /// Edits the kind data in place (placeholder, max_len, step, ...); one `Kind` entry if it
    /// changed. The closure must not change the kind itself (it is checked: a different tag
    /// restores the old kind and returns `false`).
    pub fn edit_kind(&mut self, id: WidgetId, f: impl FnOnce(&mut NodeKind)) -> bool {
        let Some(node) = self.get_mut(id) else { return false };
        let old = node.kind.clone();
        f(&mut node.kind);
        if node.kind.tag() != old.tag() {
            node.kind = old;
            return false;
        }
        node.kind.normalize();
        if node.kind != old {
            self.push(UiChange::Kind(id));
        }
        true
    }

    pub fn set_visible(&mut self, id: WidgetId, visible: bool) -> bool {
        let Some(n) = self.get_mut(id) else { return false };
        if n.visible != visible {
            n.visible = visible;
            self.push(UiChange::Visible(id));
        }
        true
    }

    pub fn set_enabled(&mut self, id: WidgetId, enabled: bool) -> bool {
        let Some(n) = self.get_mut(id) else { return false };
        if n.enabled != enabled {
            n.enabled = enabled;
            self.push(UiChange::Enabled(id));
        }
        true
    }

    /// Opts the node in or out of `Hover` signals. One `HoverSignals` entry if the flag changed
    /// (a node created this frame is covered by `Created`).
    pub fn set_hover_signals(&mut self, id: WidgetId, on: bool) -> bool {
        let Some(n) = self.get_mut(id) else { return false };
        if n.hover_signals != on {
            n.hover_signals = on;
            self.push(UiChange::HoverSignals(id));
        }
        true
    }

    /// Replaces the classes with one class (an empty name clears them).
    pub fn set_class(&mut self, id: WidgetId, name: &str) -> bool {
        if name.is_empty() { self.set_classes(id, &[]) } else { self.set_classes(id, &[name]) }
    }

    /// Replaces the classes, in order.
    pub fn set_classes(&mut self, id: WidgetId, names: &[&str]) -> bool {
        if !self.contains(id) {
            return false;
        }
        let ids: SmallVec<[ClassId; 2]> = names.iter().map(|n| self.class_id(n)).collect();
        let n = self.get_mut(id).expect("checked");
        if n.classes != ids {
            n.classes = ids;
            self.push(UiChange::Classes(id));
        }
        true
    }

    pub fn add_class(&mut self, id: WidgetId, name: &str) -> bool {
        let mut names: Vec<String> = self.class_names(id).into_iter().map(String::from).collect();
        if !self.contains(id) {
            return false;
        }
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        self.set_classes(id, &refs)
    }

    pub fn remove_class(&mut self, id: WidgetId, name: &str) -> bool {
        let names: Vec<String> = self.class_names(id).into_iter().filter(|n| *n != name).map(String::from).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        self.set_classes(id, &refs)
    }

    /// Replaces the inline style.
    pub fn set_style(&mut self, id: WidgetId, style: Style) -> bool {
        self.edit_style(id, |s| *s = style)
    }

    /// Edits the inline style; one `Style` entry if it changed.
    pub fn edit_style(&mut self, id: WidgetId, f: impl FnOnce(&mut Style)) -> bool {
        let Some(n) = self.get_mut(id) else { return false };
        let old = n.style;
        f(&mut n.style);
        if n.style != old {
            self.push(UiChange::Style(id));
        }
        true
    }

    /// A guard that derefs to the node's inline `Style` and writes one `Style` entry when it
    /// drops, if the style changed. `None` for a stale id.
    pub fn style_mut(&mut self, id: WidgetId) -> Option<StyleMut<'_>> {
        let old = self.get(id)?.style;
        Some(StyleMut { tree: self, id, old })
    }

    // ----- theme and fonts -------------------------------------------------------------------

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Replaces the theme; one `Theme` journal entry (backends restyle everything).
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.journal.push(UiChange::Theme);
    }

    /// The style of `id` for `state`: theme, classes, inline style and state styles (see
    /// [`Theme::resolve`]). A node that is disabled (own flag or an ancestor's) gets the
    /// `disabled` state on top of `state`.
    pub fn resolve(&self, id: WidgetId, mut state: WidgetState) -> Option<Style> {
        let node = self.get(id)?;
        state.disabled |= !self.is_enabled(id);
        Some(self.theme.resolve(node.kind.tag(), node.classes.iter().filter_map(|c| self.class_name(*c)), &node.style, state))
    }

    /// Registers a font; one `Font` journal entry. Loading a font under a name that exists
    /// returns a new id (the old one stays valid).
    pub fn load_font(&mut self, name: &str, bytes: impl Into<Arc<[u8]>>) -> FontId {
        let id = FontId(self.fonts.len() as u32);
        self.fonts.push(FontData { name: name.into(), bytes: bytes.into() });
        self.journal.push(UiChange::Font(id));
        id
    }

    pub fn font(&self, id: FontId) -> Option<&FontData> {
        self.fonts.get(id.0 as usize)
    }

    /// The newest font loaded under `name`.
    pub fn font_by_name(&self, name: &str) -> Option<FontId> {
        self.fonts.iter().rposition(|f| &*f.name == name).map(|i| FontId(i as u32))
    }

    pub fn fonts(&self) -> &[FontData] {
        &self.fonts
    }

    // ----- bindings (stored in `UiBindings`, see bindings.rs) ---------------------------------

    fn bind(&mut self, id: WidgetId, target: BindTarget, eval: Erased) {
        if self.contains(id) {
            self.pending_binds.push(PendingBind { id, target, eval });
        }
    }

    /// Binds the text / label of a node to game state.
    pub fn bind_text(&mut self, id: WidgetId, b: Bind<String>) {
        self.bind(id, BindTarget::Text, b.erase(BoundValue::Text));
    }

    /// Binds a slider value.
    pub fn bind_value(&mut self, id: WidgetId, b: Bind<f32>) {
        self.bind(id, BindTarget::Value, b.erase(BoundValue::F32));
    }

    /// Binds a checkbox's checked state.
    pub fn bind_checked(&mut self, id: WidgetId, b: Bind<bool>) {
        self.bind(id, BindTarget::Checked, b.erase(BoundValue::Bool));
    }

    pub fn bind_visible(&mut self, id: WidgetId, b: Bind<bool>) {
        self.bind(id, BindTarget::Visible, b.erase(BoundValue::Bool));
    }

    pub fn bind_enabled(&mut self, id: WidgetId, b: Bind<bool>) {
        self.bind(id, BindTarget::Enabled, b.erase(BoundValue::Bool));
    }

    /// Binds the (single) class of a node.
    pub fn bind_class(&mut self, id: WidgetId, b: Bind<String>) {
        self.bind(id, BindTarget::Class, b.erase(BoundValue::Text));
    }

    pub fn bind_image(&mut self, id: WidgetId, b: Bind<ImageId>) {
        self.bind(id, BindTarget::Image, b.erase(BoundValue::Image));
    }
}

/// Checks `v` fits `kind` and normalizes it: slider clamped (NaN refused), text cut to `max_len`.
fn sanitize(kind: &NodeKind, v: UiValue) -> Option<UiValue> {
    match (kind, v) {
        (NodeKind::Checkbox { .. }, UiValue::Bool(b)) => Some(UiValue::Bool(b)),
        (NodeKind::Slider { min, max, .. }, UiValue::F32(x)) if !x.is_nan() => Some(UiValue::F32(clamp_slider(*min, *max, x))),
        (NodeKind::TextInput { max_len, .. }, UiValue::Text(t)) => {
            let t = if *max_len > 0 && t.chars().count() > *max_len as usize { t.chars().take(*max_len as usize).collect() } else { t };
            Some(UiValue::Text(t))
        }
        _ => None,
    }
}

/// Stores a sanitized value; `true` if it differed.
fn apply_value(kind: &mut NodeKind, v: UiValue) -> bool {
    match (kind, v) {
        (NodeKind::Checkbox { checked, .. }, UiValue::Bool(b)) => std::mem::replace(checked, b) != b,
        (NodeKind::Slider { value, .. }, UiValue::F32(x)) => std::mem::replace(value, x) != x,
        (NodeKind::TextInput { value, .. }, UiValue::Text(t)) if *value != t => {
            *value = t;
            true
        }
        _ => false,
    }
}
