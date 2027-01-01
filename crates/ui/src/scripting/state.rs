//! Shared state, constants, handles and queued operations for UI scripting.

use std::collections::HashMap;

use crate::id::{Owner, WidgetId};
use crate::node::{Anchor, ImageFit, KindTag, Layer, NodeKind};
use crate::signal::UiValue;
use crate::style::{Color, NineSliceStyle, Size};

/// Namespace of the host functions and the event.
pub const NS: &str = "ui";
/// Owner of the namespace in the API index.
pub const OWNER: &str = "efeengine-ui";
/// Name of the event struct (payload of `ui.signal`).
pub const SIGNAL_STRUCT: &str = "UiSignal";

/// Status codes of the host functions (0 is ok). Creating functions return `-code`.
pub const STATUS_OK: i32 = 0;
/// Unknown, stale, removed or foreign handle (also: no such key).
pub const STATUS_BAD_HANDLE: i32 = 1;
/// The call does not fit the widget (`set_text` on a slider, a child under a text, ...).
pub const STATUS_WRONG_KIND: i32 = 2;
/// The mod's node limit is reached.
pub const STATUS_LIMIT: i32 = 3;
/// Not allowed for this caller (changing a mount point, a modal layer for a mod).
pub const STATUS_DENIED: i32 = 4;
/// A bad argument (empty or taken key, unknown anchor).
pub const STATUS_BAD_ARG: i32 = 5;

/// `kind` values of the `ui.signal` payload.
pub mod signal_kind {
    /// A button was pressed and released.
    pub const CLICK: u32 = 1;
    /// A checkbox, slider or text input changed: `value` is 0 / 1, the slider value, or the text length in chars.
    pub const CHANGED: u32 = 2;
    /// Enter in a text input (read the text with `ui.get_text`).
    pub const SUBMIT: u32 = 3;
    /// Keyboard focus gained.
    pub const FOCUS_GAINED: u32 = 4;
    /// Keyboard focus lost.
    pub const FOCUS_LOST: u32 = 5;
    /// Pointer entered (nodes with `ui.set_hover_signals`).
    pub const HOVER_ENTER: u32 = 6;
    /// Pointer left.
    pub const HOVER_LEAVE: u32 = 7;
}

pub(super) const SIGNAL_SIZE: usize = 16;

/// A violation a module caused, for tests and diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub module: String,
    pub function: &'static str,
    pub status: i32,
}

#[derive(Clone, Debug)]
pub(super) enum Cache {
    None,
    Text(String),
    Bool(bool),
    F32(f32),
}

#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub(super) widget: Option<WidgetId>,
    pub(super) tag: KindTag,
    /// Created by this module (counts toward the limit, removed with it).
    pub(super) own: bool,
    /// A mount point exposed by the game: only usable as a parent.
    pub(super) mount: bool,
    pub(super) cache: Cache,
}

pub(super) struct ModState {
    pub(super) name: String,
    pub(super) trusted: bool,
    pub(super) generation: u64,
    pub(super) owner: Owner,
    pub(super) next_local: u32,
    pub(super) entries: HashMap<u32, Entry>,
    /// Script-side key (without prefix) to local handle.
    pub(super) keys: HashMap<String, u32>,
    /// Mount points this module already got a handle for.
    pub(super) mounts: HashMap<String, u32>,
    /// `(function, status)` pairs already logged.
    pub(super) logged: Vec<(&'static str, i32)>,
}

impl ModState {
    fn new(name: &str, trusted: bool, generation: u64) -> Self {
        let owner = if trusted { Owner::Plugin(format!("script:{name}").into()) } else { Owner::Mod(name.into()) };
        ModState {
            name: name.to_string(),
            trusted,
            generation,
            owner,
            next_local: 1,
            entries: HashMap::new(),
            keys: HashMap::new(),
            mounts: HashMap::new(),
            logged: Vec::new(),
        }
    }

    pub(super) fn owned(&self) -> usize {
        self.entries.values().filter(|e| e.own).count()
    }

    /// The key as stored in the tree: prefixed for mods.
    pub(super) fn full_key(&self, key: &str) -> String {
        if self.trusted { key.to_string() } else { format!("mod:{}/{key}", self.name) }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Op {
    Layer { local: u32, key: String, layer: Layer },
    Create { local: u32, parent: u32, kind: NodeKind },
    Key { local: u32, key: String },
    Remove { local: u32 },
    Text { local: u32, text: String },
    Value { local: u32, value: UiValue },
    Visible { local: u32, on: bool },
    Enabled { local: u32, on: bool },
    Hover { local: u32, on: bool },
    Classes { local: u32, names: Vec<String> },
    AddClass { local: u32, name: String },
    RemoveClass { local: u32, name: String },
    Style { local: u32, change: StyleOp },
}

#[derive(Clone, Copy, Debug)]
pub(super) enum StyleOp {
    Row(bool),
    Size(Size, Size),
    Padding(f32),
    Gap(f32),
    Background(Color),
    NineSlice(NineSliceStyle),
    TextColor(Color),
    FontSize(f32),
}

pub(super) struct Inner {
    pub(super) mods: HashMap<u32, ModState>,
    /// `(module id, call order, op)`.
    pub(super) ops: Vec<(u32, u64, Op)>,
    pub(super) seq: u64,
    /// Mount points the game exposed, with the id they had at the last refresh.
    pub(super) exposed: HashMap<String, Option<WidgetId>>,
    /// Every keyed node, refreshed only while a trusted script exists.
    pub(super) all_keys: HashMap<String, WidgetId>,
    pub(super) any_trusted: bool,
    pub(super) max_nodes: usize,
    pub(super) max_nodes_of: HashMap<String, usize>,
    pub(super) allow_modal: bool,
    pub(super) z_range: (i32, i32),
    pub(super) violations: Vec<Violation>,
    pub(super) pending_logs: Vec<String>,
    /// Owners whose nodes must be removed on the next `apply` (unloaded or reloaded modules).
    pub(super) stale_owners: Vec<Owner>,
}

impl Inner {
    pub(super) fn new() -> Self {
        Inner {
            mods: HashMap::new(),
            ops: Vec::new(),
            seq: 0,
            exposed: HashMap::new(),
            all_keys: HashMap::new(),
            any_trusted: false,
            max_nodes: 256,
            max_nodes_of: HashMap::new(),
            allow_modal: false,
            z_range: (0, 100),
            violations: Vec::new(),
            pending_logs: Vec::new(),
            stale_owners: Vec::new(),
        }
    }
}

/// The caller of a host function.
pub(super) struct Who {
    pub(super) id: u32,
    pub(super) name: String,
    pub(super) trusted: bool,
    pub(super) generation: u64,
}

pub(super) fn handle_of(module: u32, local: u32) -> i64 {
    (((module as u64 + 1) << 32) | local as u64) as i64
}

/// The module part and the local part of a handle, `None` for anything that cannot be one.
pub(super) fn split_handle(h: i64) -> Option<(u32, u32)> {
    if h <= 0 {
        return None;
    }
    let hi = (h as u64) >> 32;
    let lo = h as u64 as u32;
    if hi == 0 || lo == 0 { None } else { Some((hi as u32 - 1, lo)) }
}

impl Inner {
    /// Drop state and queued ops if this module id was reloaded in place since its last UI call.
    pub(super) fn retire_if_stale(&mut self, w: &Who) {
        if self.mods.get(&w.id).is_some_and(|st| st.generation != w.generation)
            && let Some(old) = self.mods.remove(&w.id)
        {
            self.stale_owners.push(old.owner);
            self.ops.retain(|(om, _, _)| *om != w.id);
        }
    }

    pub(super) fn state(&mut self, w: &Who) -> &mut ModState {
        if w.trusted {
            self.any_trusted = true;
        }
        self.mods.entry(w.id).or_insert_with(|| ModState::new(&w.name, w.trusted, w.generation))
    }

    /// Record and (once per module, function and status) log a refused call; returns `status`.
    pub(super) fn deny(&mut self, w: &Who, function: &'static str, status: i32) -> i32 {
        if self.violations.len() >= 64 {
            self.violations.remove(0);
        }
        self.violations.push(Violation { module: w.name.clone(), function, status });
        let st = self.state(w);
        if !st.logged.contains(&(function, status)) {
            st.logged.push((function, status));
            self.pending_logs
                .push(format!("[{}] ui.{function} refused (status {status}); further identical refusals are not logged", w.name));
        }
        status
    }

    /// The entry behind `handle` for this caller. `modify`: a mount point is refused.
    pub(super) fn lookup(&mut self, w: &Who, function: &'static str, handle: i64, modify: bool) -> Result<(u32, Entry), i32> {
        let found = match split_handle(handle) {
            Some((m, local)) if m == w.id => self.mods.get(&w.id).and_then(|s| s.entries.get(&local)).cloned().map(|e| (local, e)),
            _ => None,
        };
        match found {
            None => Err(self.deny(w, function, STATUS_BAD_HANDLE)),
            Some((_, e)) if modify && e.mount => Err(self.deny(w, function, STATUS_DENIED)),
            Some(x) => Ok(x),
        }
    }

    pub(super) fn push(&mut self, w: &Who, op: Op) {
        self.seq += 1;
        self.ops.push((w.id, self.seq, op));
    }

    fn limit_for(&self, w: &Who) -> usize {
        if w.trusted { usize::MAX } else { self.max_nodes_of.get(&w.name).copied().unwrap_or(self.max_nodes) }
    }

    pub(super) fn layer(&mut self, w: &Who, name: &str, z: i32, anchor: i32, modal: bool) -> i64 {
        const F: &str = "layer";
        let Some(anchor) = anchor_from(anchor) else { return -(self.deny(w, F, STATUS_BAD_ARG) as i64) };
        if name.is_empty() {
            return -(self.deny(w, F, STATUS_BAD_ARG) as i64);
        }
        if !w.trusted && modal && !self.allow_modal {
            return -(self.deny(w, F, STATUS_DENIED) as i64);
        }
        let z = if w.trusted { z } else { z.clamp(self.z_range.0, self.z_range.1) };
        let layer = Layer { z, modal, anchor, offset: (0.0, 0.0), window: 0 };
        let limit = self.limit_for(w);
        let st = self.state(w);
        let key = st.full_key(name);
        let local = match st.keys.get(name).copied() {
            Some(l) => l,
            None => {
                if st.owned() >= limit {
                    return -(self.deny(w, F, STATUS_LIMIT) as i64);
                }
                let l = st.next_local;
                st.next_local += 1;
                st.keys.insert(name.to_string(), l);
                st.entries.insert(l, Entry { widget: None, tag: KindTag::Container, own: true, mount: false, cache: Cache::None });
                l
            }
        };
        self.push(w, Op::Layer { local, key, layer });
        handle_of(w.id, local)
    }

    pub(super) fn create(&mut self, w: &Who, function: &'static str, parent: i64, kind: NodeKind) -> i64 {
        let (plocal, pe) = match self.lookup(w, function, parent, false) {
            Ok(x) => x,
            Err(s) => return -(s as i64),
        };
        if matches!(pe.tag, KindTag::Text | KindTag::Image | KindTag::Slider | KindTag::TextInput | KindTag::Checkbox | KindTag::GpuView) {
            return -(self.deny(w, function, STATUS_WRONG_KIND) as i64);
        }
        let limit = self.limit_for(w);
        let st = self.state(w);
        if st.owned() >= limit {
            return -(self.deny(w, function, STATUS_LIMIT) as i64);
        }
        let local = st.next_local;
        st.next_local += 1;
        let cache = match &kind {
            NodeKind::Text { text } => Cache::Text(text.clone()),
            NodeKind::Button { label } => Cache::Text(label.clone()),
            NodeKind::Checkbox { label, checked } => {
                let _ = label;
                Cache::Bool(*checked)
            }
            NodeKind::Slider { value, .. } => Cache::F32(*value),
            NodeKind::TextInput { value, .. } => Cache::Text(value.clone()),
            _ => Cache::None,
        };
        st.entries.insert(local, Entry { widget: None, tag: kind.tag(), own: true, mount: false, cache });
        self.push(w, Op::Create { local, parent: plocal, kind });
        handle_of(w.id, local)
    }
}

fn anchor_from(i: i32) -> Option<Anchor> {
    Some(match i {
        0 => Anchor::Fill,
        1 => Anchor::Center,
        2 => Anchor::TopLeft,
        3 => Anchor::Top,
        4 => Anchor::TopRight,
        5 => Anchor::Left,
        6 => Anchor::Right,
        7 => Anchor::BottomLeft,
        8 => Anchor::Bottom,
        9 => Anchor::BottomRight,
        _ => return None,
    })
}

pub(super) fn fit_from(i: i32) -> ImageFit {
    match i {
        1 => ImageFit::Cover,
        2 => ImageFit::Fill,
        3 => ImageFit::None,
        _ => ImageFit::Contain,
    }
}

pub(super) fn size_from(px: f32) -> Size {
    if px.is_finite() && px >= 0.0 { Size::Px(px) } else { Size::Auto }
}

pub(super) fn color_from(rgba: u32) -> Color {
    let c = |shift: u32| ((rgba >> shift) & 0xff) as f32 / 255.0;
    Color::rgba(c(24), c(16), c(8), c(0))
}
