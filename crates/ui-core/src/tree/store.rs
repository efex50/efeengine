//! `UiTree` storage, reads, keys, owners, classes and change journal.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::bindings::{BindTarget, Erased};
use crate::id::{Owner, WidgetId};
use crate::journal::UiChange;
use crate::node::{ClassId, Node, NodeKind};
use crate::signal::UiValue;
use crate::theme::Theme;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TreeError {
    #[error("stale or unknown widget id")]
    Stale,
    #[error("key `{0}` is already used by another node")]
    KeyTaken(String),
    #[error("a node cannot be moved into itself or its own subtree")]
    Cycle,
    #[error("a layer root cannot be moved")]
    LayerRoot,
    #[error("the new kind has a different node kind than the node")]
    KindMismatch,
}

/// A font loaded through [`UiTree::load_font`].
#[derive(Clone, Debug)]
pub struct FontData {
    pub name: Arc<str>,
    pub bytes: Arc<[u8]>,
}

pub(super) struct Slot {
    pub(super) generation: u32,
    pub(super) node: Option<Node>,
}

#[doc(hidden)]
pub struct PendingBind {
    pub id: WidgetId,
    pub target: BindTarget,
    pub eval: Erased,
}

/// The UI tree resource: nodes, layers, keys, theme, fonts and the change journal.
pub struct UiTree {
    pub(super) slots: Vec<Slot>,
    pub(super) free: Vec<u32>,
    pub(super) len: usize,
    pub(super) next_seq: u64,
    pub(super) keys: HashMap<Arc<str>, WidgetId>,
    class_ids: HashMap<Arc<str>, ClassId>,
    class_names: Vec<Arc<str>>,
    pub(super) theme: Theme,
    pub(super) fonts: Vec<FontData>,
    pub(super) owner: Owner,
    pub(super) journal: Vec<UiChange>,
    /// Nodes created since the last `take_changes`.
    pub(super) fresh: HashSet<WidgetId>,
    pub(super) removed_log: Vec<WidgetId>,
    #[doc(hidden)]
    pub pending_binds: Vec<PendingBind>,
}

impl Default for UiTree {
    fn default() -> Self {
        Self::new()
    }
}

impl UiTree {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            len: 0,
            next_seq: 0,
            keys: HashMap::new(),
            class_ids: HashMap::new(),
            class_names: Vec::new(),
            theme: Theme::dark(),
            fonts: Vec::new(),
            owner: Owner::Game,
            journal: Vec::new(),
            fresh: HashSet::new(),
            removed_log: Vec::new(),
            pending_binds: Vec::new(),
        }
    }

    // ----- reads -----------------------------------------------------------------------------

    /// The node of `id`, or `None` if the id is stale.
    pub fn get(&self, id: WidgetId) -> Option<&Node> {
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation == id.generation { slot.node.as_ref() } else { None }
    }

    pub(super) fn get_mut(&mut self, id: WidgetId) -> Option<&mut Node> {
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation == id.generation { slot.node.as_mut() } else { None }
    }

    pub fn contains(&self, id: WidgetId) -> bool {
        self.get(id).is_some()
    }

    /// Number of live nodes (layer roots included).
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Every live node with its id, in slot order.
    pub fn iter(&self) -> impl Iterator<Item = (WidgetId, &Node)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.node.as_ref().map(|n| (WidgetId { index: i as u32, generation: s.generation }, n)))
    }

    pub fn parent(&self, id: WidgetId) -> Option<WidgetId> {
        self.get(id)?.parent
    }

    /// The children in order (empty for a stale id).
    pub fn children(&self, id: WidgetId) -> &[WidgetId] {
        self.get(id).map(|n| n.children.as_slice()).unwrap_or(&[])
    }

    pub fn kind(&self, id: WidgetId) -> Option<&NodeKind> {
        self.get(id).map(|n| &n.kind)
    }

    /// The text a node shows: `Text` text, `Button` / `Checkbox` label, `TextInput` value.
    pub fn text_of(&self, id: WidgetId) -> Option<&str> {
        match &self.get(id)?.kind {
            NodeKind::Text { text } => Some(text),
            NodeKind::Button { label } | NodeKind::Checkbox { label, .. } => Some(label),
            NodeKind::TextInput { value, .. } => Some(value),
            _ => None,
        }
    }

    /// The value of a `Checkbox` (`Bool`), `Slider` (`F32`) or `TextInput` (`Text`).
    pub fn value(&self, id: WidgetId) -> Option<UiValue> {
        match &self.get(id)?.kind {
            NodeKind::Checkbox { checked, .. } => Some(UiValue::Bool(*checked)),
            NodeKind::Slider { value, .. } => Some(UiValue::F32(*value)),
            NodeKind::TextInput { value, .. } => Some(UiValue::Text(value.clone())),
            _ => None,
        }
    }

    pub fn visible(&self, id: WidgetId) -> Option<bool> {
        self.get(id).map(|n| n.visible)
    }

    pub fn enabled(&self, id: WidgetId) -> Option<bool> {
        self.get(id).map(|n| n.enabled)
    }

    /// `true` if the node and all its ancestors are visible.
    pub fn is_shown(&self, id: WidgetId) -> bool {
        self.chain_all(id, |n| n.visible)
    }

    /// `true` if the node and all its ancestors are enabled.
    pub fn is_enabled(&self, id: WidgetId) -> bool {
        self.chain_all(id, |n| n.enabled)
    }

    fn chain_all(&self, id: WidgetId, f: impl Fn(&Node) -> bool) -> bool {
        let mut cur = Some(id);
        while let Some(c) = cur {
            let Some(n) = self.get(c) else { return false };
            if !f(n) {
                return false;
            }
            cur = n.parent;
        }
        true
    }

    pub fn owner_of(&self, id: WidgetId) -> Option<&Owner> {
        self.get(id).map(|n| &n.owner)
    }

    /// The root layer node a node lives under (itself for a layer root).
    pub fn layer_of(&self, id: WidgetId) -> Option<WidgetId> {
        let mut cur = id;
        loop {
            let n = self.get(cur)?;
            match n.parent {
                Some(p) => cur = p,
                None => return Some(cur),
            }
        }
    }

    /// The layer roots, lowest z first (creation order for equal z).
    pub fn layers(&self) -> Vec<WidgetId> {
        let mut v: Vec<(i32, u64, WidgetId)> = self.iter().filter_map(|(id, n)| n.layer.map(|l| (l.z, n.seq, id))).collect();
        v.sort_by_key(|(z, seq, _)| (*z, *seq));
        v.into_iter().map(|(_, _, id)| id).collect()
    }

    /// The layer roots shown in `window`, lowest z first.
    pub fn layers_in(&self, window: u32) -> Vec<WidgetId> {
        self.layers().into_iter().filter(|id| self.layer_window(*id) == Some(window)).collect()
    }

    /// The window a layer root is shown in (`None` if `id` is not a layer root).
    pub fn layer_window(&self, id: WidgetId) -> Option<u32> {
        self.get(id)?.layer.map(|l| l.window)
    }

    /// The window the node `id` is shown in: that of the layer it lives on.
    pub fn window_of(&self, id: WidgetId) -> Option<u32> {
        self.layer_window(self.layer_of(id)?)
    }

    /// Every window that has a layer, ascending.
    pub fn layer_windows(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.iter().filter_map(|(_, n)| n.layer.map(|l| l.window)).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The journal entries that would build the tree from nothing: what a backend that joins
    /// late (a new window's) is synced with. Parents come before their children.
    pub fn snapshot_changes(&self) -> Vec<UiChange> {
        let mut out = vec![UiChange::Theme];
        out.extend((0..self.fonts().len()).map(|i| UiChange::Font(crate::style::FontId(i as u32))));
        for root in self.layers() {
            out.extend(self.subtree(root).into_iter().map(UiChange::Created));
        }
        out
    }

    /// `true` if a visible modal layer exists (in any window).
    pub fn modal_active(&self) -> bool {
        self.iter().any(|(id, n)| n.layer.is_some_and(|l| l.modal) && n.visible && self.is_shown(id))
    }

    /// `true` if a visible modal layer sits above the layer `id` lives on (higher `z`, same window).
    pub fn is_below_modal(&self, id: WidgetId) -> bool {
        let Some(own) = self.layer_of(id).and_then(|l| self.get(l)).and_then(|n| n.layer) else { return false };
        self.iter().any(|(m, n)| n.layer.is_some_and(|l| l.modal && l.z > own.z && l.window == own.window) && self.is_shown(m))
    }

    /// All nodes under `id`, depth first, `id` itself first (empty for a stale id).
    pub fn subtree(&self, id: WidgetId) -> Vec<WidgetId> {
        let mut out = Vec::new();
        if !self.contains(id) {
            return out;
        }
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            out.push(c);
            if let Some(n) = self.get(c) {
                stack.extend(n.children.iter().rev().copied());
            }
        }
        out
    }

    /// Ids of all nodes owned by `owner`.
    pub fn nodes_of(&self, owner: &Owner) -> Vec<WidgetId> {
        self.iter().filter(|(_, n)| &n.owner == owner).map(|(id, _)| id).collect()
    }

    // ----- keys ------------------------------------------------------------------------------

    /// The node with string key `key`.
    pub fn find(&self, key: &str) -> Option<WidgetId> {
        let id = self.keys.get(key).copied()?;
        // Invariant: `remove` drops the key of every node it frees, so the table never holds a
        // dead id. Checked anyway: a stale entry must never be handed out.
        debug_assert!(self.contains(id), "key table holds a dead id for `{key}`");
        self.contains(id).then_some(id)
    }

    pub fn key_of(&self, id: WidgetId) -> Option<&str> {
        self.get(id)?.key.as_deref()
    }

    /// Gives a node a key, unique in the tree (replaces its old key). Setting the key a node
    /// already has is fine.
    pub fn set_key(&mut self, id: WidgetId, key: &str) -> Result<(), TreeError> {
        if !self.contains(id) {
            return Err(TreeError::Stale);
        }
        if let Some(&other) = self.keys.get(key) {
            return if other == id { Ok(()) } else { Err(TreeError::KeyTaken(key.to_string())) };
        }
        let key: Arc<str> = key.into();
        let node = self.get_mut(id).expect("checked");
        if let Some(old) = node.key.replace(key.clone()) {
            self.keys.remove(&old);
        }
        self.keys.insert(key, id);
        Ok(())
    }

    pub fn clear_key(&mut self, id: WidgetId) {
        if let Some(old) = self.get_mut(id).and_then(|n| n.key.take()) {
            self.keys.remove(&old);
        }
    }

    // ----- owners ----------------------------------------------------------------------------

    /// The owner given to nodes created from now on.
    pub fn owner(&self) -> &Owner {
        &self.owner
    }

    /// Sets the owner of nodes created from now on; returns the previous one.
    pub fn set_owner(&mut self, owner: Owner) -> Owner {
        std::mem::replace(&mut self.owner, owner)
    }

    /// Runs `f` with `owner` as the current owner.
    pub fn with_owner<R>(&mut self, owner: Owner, f: impl FnOnce(&mut UiTree) -> R) -> R {
        let prev = self.set_owner(owner);
        let r = f(self);
        self.owner = prev;
        r
    }

    /// Removes every node of `owner` (with their subtrees); returns how many nodes went.
    pub fn remove_owner(&mut self, owner: &Owner) -> usize {
        let before = self.len;
        for id in self.nodes_of(owner) {
            self.remove(id);
        }
        before - self.len
    }

    // ----- classes ---------------------------------------------------------------------------

    /// The id of class `name`, interning it on first use.
    pub fn class_id(&mut self, name: &str) -> ClassId {
        if let Some(&id) = self.class_ids.get(name) {
            return id;
        }
        let id = ClassId(self.class_names.len() as u32);
        let name: Arc<str> = name.into();
        self.class_names.push(name.clone());
        self.class_ids.insert(name, id);
        id
    }

    pub fn class_name(&self, id: ClassId) -> Option<&str> {
        self.class_names.get(id.0 as usize).map(|s| &**s)
    }

    /// The class names of a node, in order.
    pub fn class_names(&self, id: WidgetId) -> Vec<&str> {
        self.get(id).map(|n| n.classes.iter().filter_map(|c| self.class_name(*c)).collect()).unwrap_or_default()
    }

    pub fn has_class(&self, id: WidgetId, name: &str) -> bool {
        self.class_names(id).contains(&name)
    }

    // ----- journal ---------------------------------------------------------------------------

    pub(super) fn push(&mut self, change: UiChange) {
        if let Some(id) = change.widget()
            && !matches!(change, UiChange::Created(_) | UiChange::Removed(_))
            && self.fresh.contains(&id)
        {
            return;
        }
        self.journal.push(change);
    }

    /// Asks the backends to drop the keyboard focus of the text input in `window` (a core
    /// `WindowId`'s number, 0 = main): the next `sync` unfocuses it, the backend reports
    /// `Focus(false)` and its capture's `keyboard` goes false, so the game gets its keys back.
    /// Does nothing when no text input has focus there. Use it when a form is done (submit,
    /// Escape, a tab switch).
    pub fn blur_window(&mut self, window: u32) {
        self.journal.push(UiChange::Blur(Some(window)));
    }

    /// [`blur_window`](Self::blur_window) for every window.
    pub fn blur(&mut self) {
        self.journal.push(UiChange::Blur(None));
    }

    /// Asks the backends to scroll the node into view (one [`UiChange::ScrollTo`] entry, a
    /// command like [`UiChange::Blur`]). Returns `false` for a stale id.
    pub fn scroll_into_view(&mut self, id: WidgetId) -> bool {
        if !self.contains(id) {
            return false;
        }
        self.journal.push(UiChange::ScrollTo(id));
        true
    }

    /// [`scroll_into_view`](Self::scroll_into_view) for the node with string key `key`. Returns
    /// `false` when no such node exists.
    pub fn scroll_to_key(&mut self, key: &str) -> bool {
        let Some(id) = self.find(key) else { return false };
        self.scroll_into_view(id)
    }

    /// The changes since the last [`take_changes`](Self::take_changes).
    pub fn changes(&self) -> &[UiChange] {
        &self.journal
    }

    /// Takes the journal (the UI plugin does this once per frame before `sync`).
    ///
    /// `Moved` entries are coalesced here: one per node (the last one's place in the journal),
    /// rewritten to the node's final parent and index, so every `index` is valid against the
    /// final tree whatever moves, inserts and removals came after the entry was written (see
    /// [`UiChange`]).
    pub fn take_changes(&mut self) -> Vec<UiChange> {
        self.fresh.clear();
        let mut journal = std::mem::take(&mut self.journal);
        let mut last: HashMap<WidgetId, usize> = HashMap::new();
        for (i, c) in journal.iter().enumerate() {
            if let UiChange::Moved { id, .. } = c {
                last.insert(*id, i);
            }
        }
        if !last.is_empty() {
            let mut i = 0;
            journal.retain_mut(|c| {
                let keep = match c {
                    UiChange::Moved { id, parent, index } => {
                        if last.get(id) != Some(&i) {
                            false
                        } else if let Some(p) = self.get(*id).and_then(|n| n.parent) {
                            *parent = p;
                            *index = self.get(p).and_then(|pn| pn.children.iter().position(|c| c == id)).unwrap_or(0) as u32;
                            true
                        } else {
                            false
                        }
                    }
                    _ => true,
                };
                i += 1;
                keep
            });
        }
        journal
    }

    /// Whether the bindings system has anything to absorb (new registrations or removed ids).
    #[doc(hidden)]
    pub fn has_binding_work(&self) -> bool {
        !self.pending_binds.is_empty() || !self.removed_log.is_empty()
    }

    /// Ids removed since the last call (the bindings system drops their bindings).
    #[doc(hidden)]
    pub fn take_removed(&mut self) -> Vec<WidgetId> {
        std::mem::take(&mut self.removed_log)
    }
}
