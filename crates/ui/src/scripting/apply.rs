//! `UiScripts` resource, main-thread op application, signal delivery and host call helpers.

use std::sync::{Arc, Mutex, MutexGuard};

use efeengine_core::efevm::{Caller, Trap};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId, ScriptEvent, ScriptHost};

use super::state::{Cache, Inner, ModState, NS, Op, SIGNAL_SIZE, STATUS_OK, StyleOp, Violation, Who, handle_of, signal_kind};
use crate::signal::{UiSignal, UiSignalKind, UiValue};
use crate::style::{Direction, Edges};
use crate::tree::UiTree;

/// What the game holds to configure and inspect script access to the UI. Inserted as a resource
/// by `UiPlugin`; cheap to clone (a handle to the shared table).
#[derive(Clone)]
pub struct UiScripts {
    pub(super) shared: Arc<Mutex<Inner>>,
}

impl UiScripts {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Let mods use the node `key` as a parent (a mount point): `ui.find(key)` gives them a
    /// handle for creating widgets under it, nothing more. Safe to call before the node exists.
    pub fn expose(&self, key: &str) {
        self.lock().exposed.entry(key.to_string()).or_insert(None);
    }

    /// Stop exposing `key` (handles mods already got stay usable until their node is gone).
    pub fn unexpose(&self, key: &str) {
        self.lock().exposed.remove(key);
    }

    /// Nodes per mod (default 256).
    pub fn set_max_nodes(&self, n: usize) {
        self.lock().max_nodes = n;
    }

    /// Nodes for one mod (by its id), overriding the default.
    pub fn set_max_nodes_for(&self, module: &str, n: usize) {
        self.lock().max_nodes_of.insert(module.to_string(), n);
    }

    /// Allow modal layers for mods (default: refused with `STATUS_DENIED`).
    pub fn allow_modal(&self, yes: bool) {
        self.lock().allow_modal = yes;
    }

    /// The `z` range mod layers are clamped to (default `0..=100`).
    pub fn set_z_range(&self, min: i32, max: i32) {
        self.lock().z_range = (min.min(max), min.max(max));
    }

    /// Nodes (layers included) the module called `module` created and still has.
    pub fn nodes_of(&self, module: &str) -> usize {
        self.lock().mods.values().filter(|m| m.name == module).map(ModState::owned).sum()
    }

    /// The last refused calls (at most 64), oldest first.
    pub fn violations(&self) -> Vec<Violation> {
        self.lock().violations.clone()
    }

    pub fn clear_violations(&self) {
        self.lock().violations.clear();
    }

    /// Apply the operations queued by scripts this frame (called by the plugin's system; public
    /// for tests that drive the tree by hand).
    pub fn apply(&self, tree: &mut UiTree, scripting: &efeengine_core::scripting::Scripting) {
        let mut g = self.lock();
        // Unloaded or in-place reloaded modules take their old nodes with them.
        let gone: Vec<u32> =
            g.mods.iter().filter(|&(&m, st)| scripting.module_generation(ModuleId(m)) != Some(st.generation)).map(|(&m, _)| m).collect();
        for m in gone {
            if let Some(st) = g.mods.remove(&m) {
                g.stale_owners.push(st.owner);
            }
            g.ops.retain(|(om, _, _)| *om != m);
        }
        let stale_owners = std::mem::take(&mut g.stale_owners);
        for owner in stale_owners {
            tree.remove_owner(&owner);
        }
        let mut ops = std::mem::take(&mut g.ops);
        ops.sort_by_key(|(m, seq, _)| (*m, *seq));
        let mut notes: Vec<String> = Vec::new();
        for (m, _, op) in ops {
            let Some(st) = g.mods.get_mut(&m) else { continue };
            let owner = st.owner.clone();
            let name = st.name.clone();
            let mut fail = |what: &str| notes.push(format!("[{name}] ui: {what}"));
            tree.with_owner(owner, |tree| apply_op(tree, st, op, &mut fail));
        }
        // Entries whose node is gone (removed with a parent, removed by the game, never created).
        for st in g.mods.values_mut() {
            let dead: Vec<u32> = st.entries.iter().filter(|(_, e)| e.widget.is_none_or(|w| !tree.contains(w))).map(|(l, _)| *l).collect();
            if !dead.is_empty() {
                for l in &dead {
                    st.entries.remove(l);
                }
                st.keys.retain(|_, l| !dead.contains(l));
                st.mounts.retain(|_, l| !dead.contains(l));
            }
        }
        // Mount points and, for trusted scripts, the key table the next frame's `find` reads.
        let keys: Vec<String> = g.exposed.keys().cloned().collect();
        for k in keys {
            let id = tree.find(&k);
            g.exposed.insert(k, id);
        }
        if g.any_trusted {
            g.all_keys = tree.iter().filter_map(|(id, n)| n.key().map(|k| (k.to_string(), id))).collect();
        }
        drop(g);
        for n in notes {
            global_warn(&n);
        }
    }

    /// Update the caches and make the targeted script events of this frame's signals.
    pub(super) fn deliver(&self, signals: &[UiSignal], scripting: &efeengine_core::scripting::Scripting) -> Vec<(ModuleId, ScriptEvent)> {
        let mut g = self.lock();
        if g.mods.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for s in signals {
            let mut targets: Vec<(u32, u32)> = g
                .mods
                .iter()
                .filter(|&(&m, st)| scripting.module_generation(ModuleId(m)) == Some(st.generation))
                .flat_map(|(m, st)| st.entries.iter().filter(|(_, e)| e.widget == Some(s.widget) && !e.mount).map(|(l, _)| (*m, *l)))
                .collect();
            targets.sort_unstable();
            for (m, l) in targets {
                let (kind, value) = match &s.kind {
                    UiSignalKind::Click => (signal_kind::CLICK, 0.0),
                    UiSignalKind::Changed(v) => {
                        if let Some(e) = g.mods.get_mut(&m).and_then(|st| st.entries.get_mut(&l)) {
                            match v {
                                UiValue::Bool(b) => e.cache = Cache::Bool(*b),
                                UiValue::F32(f) => e.cache = Cache::F32(*f),
                                UiValue::Text(t) => e.cache = Cache::Text(t.clone()),
                            }
                        }
                        let value = match v {
                            UiValue::Bool(b) => f32::from(u8::from(*b)),
                            UiValue::F32(f) => *f,
                            UiValue::Text(t) => t.chars().count() as f32,
                        };
                        (signal_kind::CHANGED, value)
                    }
                    UiSignalKind::Submit(t) => {
                        if let Some(e) = g.mods.get_mut(&m).and_then(|st| st.entries.get_mut(&l)) {
                            e.cache = Cache::Text(t.clone());
                        }
                        (signal_kind::SUBMIT, 0.0)
                    }
                    UiSignalKind::Focus(true) => (signal_kind::FOCUS_GAINED, 0.0),
                    UiSignalKind::Focus(false) => (signal_kind::FOCUS_LOST, 0.0),
                    UiSignalKind::Hover(true) => (signal_kind::HOVER_ENTER, 0.0),
                    UiSignalKind::Hover(false) => (signal_kind::HOVER_LEAVE, 0.0),
                    _ => continue,
                };
                let mut payload = Vec::with_capacity(SIGNAL_SIZE);
                payload.extend_from_slice(&(handle_of(m, l) as u64).to_le_bytes());
                payload.extend_from_slice(&kind.to_le_bytes());
                payload.extend_from_slice(&value.to_le_bytes());
                out.push((ModuleId(m), ScriptEvent { event: format!("{NS}.signal"), payload }));
            }
        }
        out
    }
}

fn apply_op(tree: &mut UiTree, st: &mut ModState, op: Op, fail: &mut dyn FnMut(&str)) {
    let widget = |st: &ModState, local: u32| st.entries.get(&local).and_then(|e| e.widget);
    match op {
        Op::Layer { local, key, layer } => {
            let existed = tree.find(&key);
            if existed.is_some_and(|id| st.entries.get(&local).is_some_and(|e| e.widget != Some(id))) {
                fail(&format!("layer key `{key}` is taken by another node"));
                return;
            }
            let id = tree.layer(&key, layer);
            if let Some(e) = st.entries.get_mut(&local) {
                e.widget = Some(id);
            }
        }
        Op::Create { local, parent, kind } => {
            let Some(p) = widget(st, parent).filter(|p| tree.contains(*p)) else {
                fail("parent is gone, node not created");
                return;
            };
            match tree.try_create(p, kind) {
                Ok(id) => {
                    if let Some(e) = st.entries.get_mut(&local) {
                        e.widget = Some(id);
                    }
                }
                Err(e) => fail(&format!("cannot create node: {e}")),
            }
        }
        Op::Key { local, key } => {
            let Some(id) = widget(st, local) else { return };
            if let Err(e) = tree.set_key(id, &key) {
                fail(&format!("cannot set key `{key}`: {e}"));
            }
        }
        Op::Remove { local } => {
            if let Some(id) = widget(st, local) {
                tree.remove(id);
            }
        }
        Op::Text { local, text } => {
            if let Some(id) = widget(st, local) {
                tree.set_text(id, text);
            }
        }
        Op::Value { local, value } => {
            if let Some(id) = widget(st, local) {
                tree.set_value(id, value);
            }
        }
        Op::Visible { local, on } => {
            if let Some(id) = widget(st, local) {
                tree.set_visible(id, on);
            }
        }
        Op::Enabled { local, on } => {
            if let Some(id) = widget(st, local) {
                tree.set_enabled(id, on);
            }
        }
        Op::Hover { local, on } => {
            if let Some(id) = widget(st, local) {
                tree.set_hover_signals(id, on);
            }
        }
        Op::Classes { local, names } => {
            if let Some(id) = widget(st, local) {
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                tree.set_classes(id, &refs);
            }
        }
        Op::AddClass { local, name } => {
            if let Some(id) = widget(st, local) {
                tree.add_class(id, &name);
            }
        }
        Op::RemoveClass { local, name } => {
            if let Some(id) = widget(st, local) {
                tree.remove_class(id, &name);
            }
        }
        Op::Style { local, change } => {
            if let Some(id) = widget(st, local) {
                tree.edit_style(id, |s| match change {
                    StyleOp::Row(row) => s.direction = Some(if row { Direction::Row } else { Direction::Column }),
                    StyleOp::Size(w, h) => {
                        s.width = Some(w);
                        s.height = Some(h);
                    }
                    StyleOp::Padding(p) => s.padding = Some(Edges::from(p)),
                    StyleOp::Gap(g) => s.gap = Some(g),
                    StyleOp::Background(c) => s.background = Some(c),
                    StyleOp::NineSlice(ns) => s.nine_slice = Some(ns),
                    StyleOp::TextColor(c) => s.text_color = Some(c),
                    StyleOp::FontSize(f) => s.font_size = Some(f),
                });
            }
        }
    }
}

fn who(c: &mut Caller<'_, ScriptHost>) -> Result<Who, Trap> {
    let h = c.host();
    let id = h.current_module().ok_or_else(|| Trap::Host("ui: called outside a module".into()))?;
    let name = h.module_name(id).unwrap_or("?").to_string();
    let generation = h.module_generation(id).ok_or_else(|| Trap::Host("ui: module unloaded".into()))?;
    Ok(Who { id: id.0, name, trusted: !h.is_mod(id), generation })
}

/// Run `f` on the shared table for the calling module, then log what it wanted to say.
pub(super) fn run<R>(c: &mut Caller<'_, ScriptHost>, shared: &Arc<Mutex<Inner>>, f: impl FnOnce(&mut Inner, &Who) -> R) -> Result<R, Trap> {
    let w = who(c)?;
    let (r, logs) = {
        let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
        g.retire_if_stale(&w);
        let r = f(&mut g, &w);
        (r, std::mem::take(&mut g.pending_logs))
    };
    for l in logs {
        c.host().log(LogLevel::Warn, l);
    }
    Ok(r)
}

pub(super) fn status_ok(r: Result<(), i32>) -> i32 {
    r.err().unwrap_or(STATUS_OK)
}
