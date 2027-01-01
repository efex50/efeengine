//! Registration of the `ui` script namespace, event, host functions and plugin systems.

use std::sync::{Arc, Mutex};

use efeengine_core::efevm::{ApiType as T, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc, Trap};
use efeengine_core::prelude::*;

use super::apply::{UiScripts, run, status_ok};
use super::nine;
use super::state::{
    Cache, Entry, Inner, NS, OWNER, Op, SIGNAL_SIZE, SIGNAL_STRUCT, STATUS_BAD_ARG, STATUS_BAD_HANDLE, STATUS_OK, STATUS_WRONG_KIND,
    StyleOp, color_from, fit_from, handle_of, size_from, split_handle,
};
use crate::node::{ImageId, KindTag, NodeKind};
use crate::signal::{UiSignal, UiValue};
use crate::tree::UiTree;

/// Registers the namespace, the event and every host function. Returns the handle the game uses
/// (also inserted as a resource by the plugin). Fails softly (a warning) when API registration is
/// already closed.
pub(crate) fn register(engine: &mut Engine) -> Option<UiScripts> {
    if !engine.api_open() {
        global_warn("[ui] scripting API not registered: API registration is closed (add UiPlugin before the game loop starts)");
        return None;
    }
    match register_all(engine) {
        Ok(s) => Some(s),
        Err(e) => {
            global_warn(&format!("[ui] scripting API not registered: {e}"));
            None
        }
    }
}

fn register_all(engine: &mut Engine) -> Result<UiScripts, String> {
    let e = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let shared = Arc::new(Mutex::new(Inner::new()));
    e(engine.define_namespace(
        NS,
        1,
        OWNER,
        "Game UI for scripts and mods. Widgets are `i64` handles (positive, valid only for the module that created or found them). Creating functions return a handle or a negative status; the others return a status: 0 ok, 1 bad handle, 2 wrong widget kind, 3 node limit, 4 denied, 5 bad argument. A mod can only change and remove widgets it created; the game may expose mount points (`find`) that are good as parents only. Changes apply at the end of the frame. Needs the `ui` namespace in the mod's grant; the event `ui.signal` (payload UiSignal) reports Click, Changed, Submit, Focus and Hover of the module's own widgets.",
    ))?;
    engine
        .register_struct(
            StructDesc::new(SIGNAL_STRUCT, SIGNAL_SIZE as u32, 8)
                .doc("Payload of ui.signal: what the user did to one of the module's widgets (owned, or found by a game script).")
                .field(FieldDesc::new("widget", 0, Prim::I64, 1).with_doc("The widget handle."))
                .field(
                    FieldDesc::new("kind", 8, Prim::U32, 1)
                        .with_doc("1 click, 2 changed, 3 submit, 4 focus gained, 5 focus lost, 6 hover enter, 7 hover leave."),
                )
                .field(
                    FieldDesc::new("value", 12, Prim::F32, 1)
                        .with_doc("Changed: checkbox 0 or 1, slider value, text input length in chars. Otherwise 0."),
                ),
        )
        .map_err(|e| e.to_string())?;
    e(engine.register_event(EventDesc::new(NS, "signal").payload(SIGNAL_STRUCT).doc(
        "A user action on one of the module's widgets (owned, or found by a game script). Delivered only to that module, readable the same frame; the text of a text input is read with ui.get_text.",
    )))?;

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            e(engine.register_host_fn($desc, $f))?
        };
    }
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "layer")
            .doc("Create (or get, if it exists) the layer `name`: a root container drawn at `z` (higher is on top; a mod's z is clamped to the game's range, default 0..=100), placed at `anchor` (0 fill, 1 center, 2 top-left, 3 top, 4 top-right, 5 left, 6 right, 7 bottom-left, 8 bottom, 9 bottom-right). A mod's layer is called `mod:<mod>/<name>` in the tree. `modal` captures all input below it; refused (4) for mods unless the game allows it. Returns the handle or a negative status.")
            .param("name", T::Str)
            .param("z", T::I32)
            .param("anchor", T::I32)
            .param("modal", T::Bool)
            .result("widget", T::I64),
        move |c, a, r| {
            let (name, z, anchor, modal) = (c.read_str(a.str(0)?)?, a.i32(1)?, a.i32(2)?, a.bool(3)?);
            let h = run(c, &s, |g, w| g.layer(w, &name, z, anchor, modal))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    for (name, row, doc) in [
        ("column", false, "Create a container that stacks its children top to bottom under `parent`."),
        ("row", true, "Create a container that places its children left to right under `parent`."),
    ] {
        let s = shared.clone();
        let function: &'static str = name;
        reg!(
            HostFn::new(NS, name)
                .doc(format!("{doc} Returns the handle or a negative status."))
                .param("parent", T::I64)
                .result("widget", T::I64),
            move |c, a, r| {
                let parent = a.i64(0)?;
                let h = run(c, &s, |g, w| {
                    let h = g.create(w, function, parent, NodeKind::Container);
                    if h > 0 {
                        let (_, local) = split_handle(h).expect("fresh handle");
                        g.push(w, Op::Style { local, change: StyleOp::Row(row) });
                    }
                    h
                })?;
                r.set_i64(0, h)?;
                Ok(HostOk::Continue)
            }
        );
    }
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "text")
            .doc("Create a text label under `parent`. Returns the handle or a negative status.")
            .param("parent", T::I64)
            .param("text", T::Str)
            .result("widget", T::I64),
        move |c, a, r| {
            let (parent, text) = (a.i64(0)?, c.read_str(a.str(1)?)?);
            let h = run(c, &s, |g, w| g.create(w, "text", parent, NodeKind::Text { text }))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "button")
            .doc("Create a button with `label` under `parent`; clicks arrive as ui.signal kind 1. Returns the handle or a negative status.")
            .param("parent", T::I64)
            .param("label", T::Str)
            .result("widget", T::I64),
        move |c, a, r| {
            let (parent, label) = (a.i64(0)?, c.read_str(a.str(1)?)?);
            let h = run(c, &s, |g, w| g.create(w, "button", parent, NodeKind::Button { label }))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "checkbox")
            .doc("Create a checkbox with `label` and the initial `checked` state under `parent`; changes arrive as ui.signal kind 2 (value 0 or 1). Returns the handle or a negative status.")
            .param("parent", T::I64)
            .param("label", T::Str)
            .param("checked", T::Bool)
            .result("widget", T::I64),
        move |c, a, r| {
            let (parent, label, checked) = (a.i64(0)?, c.read_str(a.str(1)?)?, a.bool(2)?);
            let h = run(c, &s, |g, w| g.create(w, "checkbox", parent, NodeKind::Checkbox { label, checked }))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "slider")
            .doc("Create a slider from `min` to `max` with the initial `value` under `parent`; changes arrive as ui.signal kind 2 (value = the slider value). Returns the handle or a negative status.")
            .param("parent", T::I64)
            .param("min", T::F32)
            .param("max", T::F32)
            .param("value", T::F32)
            .result("widget", T::I64),
        move |c, a, r| {
            let (parent, min, max, value) = (a.i64(0)?, a.f32(1)?, a.f32(2)?, a.f32(3)?);
            let h = run(c, &s, |g, w| g.create(w, "slider", parent, NodeKind::slider(min, max, value)))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "text_input")
            .doc("Create a single-line text input with the initial `text` under `parent`; edits arrive as ui.signal kind 2 and Enter as kind 3 (read the text with ui.get_text). Returns the handle or a negative status.")
            .param("parent", T::I64)
            .param("text", T::Str)
            .result("widget", T::I64),
        move |c, a, r| {
            let (parent, text) = (a.i64(0)?, c.read_str(a.str(1)?)?);
            let h = run(c, &s, |g, w| g.create(w, "text_input", parent, NodeKind::text_input(text)))?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "image")
            .doc("Create an image of texture `texture` (an id the game gave the module, for example from its own assets) under `parent`; `fit` 0 contain, 1 cover, 2 fill, 3 none. Returns the handle or a negative status.")
            .param("parent", T::I64)
            .param("texture", T::I32)
            .param("fit", T::I32)
            .result("widget", T::I64),
        move |c, a, r| {
            let (parent, texture, fit) = (a.i64(0)?, a.i32(1)?, a.i32(2)?);
            let h = run(c, &s, |g, w| {
                let kind = NodeKind::Image { texture: ImageId(texture.max(0) as u32), fit: fit_from(fit) };
                g.create(w, "image", parent, kind)
            })?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "remove")
            .doc("Remove `widget` and its children. Only widgets the module created (a layer included).")
            .param("widget", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let st = run(c, &s, |g, w| {
                status_ok(g.lookup(w, "remove", h, true).map(|(local, _)| {
                    g.push(w, Op::Remove { local });
                }))
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_key")
            .doc("Give `widget` the key `key` (unique among the module's keys; the tree key of a mod's widget is `mod:<mod>/<key>`), so `find` returns it later. Status 5 for an empty or taken key.")
            .param("widget", T::I64)
            .param("key", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, key) = (a.i64(0)?, c.read_str(a.str(1)?)?);
            let st = run(c, &s, |g, w| {
                let (local, _) = match g.lookup(w, "set_key", h, true) {
                    Ok(x) => x,
                    Err(s) => return s,
                };
                let st = g.state(w);
                if key.is_empty() || st.keys.get(&key).is_some_and(|l| *l != local) {
                    return g.deny(w, "set_key", STATUS_BAD_ARG);
                }
                st.keys.retain(|_, l| *l != local);
                st.keys.insert(key.clone(), local);
                let full = st.full_key(&key);
                g.push(w, Op::Key { local, key: full });
                STATUS_OK
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "find")
            .doc("The handle of the widget with key `key`: one of the module's own keys, else a mount point the game exposed (good as a parent only). A game script (not a mod) also finds any keyed node of the tree, as it was at the end of the last frame. Negative status 1 when there is none.")
            .param("key", T::Str)
            .result("widget", T::I64),
        move |c, a, r| {
            let key = c.read_str(a.str(0)?)?;
            let h = run(c, &s, |g, w| {
                let st = g.state(w);
                if let Some(l) = st.keys.get(&key) {
                    return handle_of(w.id, *l);
                }
                if let Some(l) = st.mounts.get(&key) {
                    return handle_of(w.id, *l);
                }
                let (found, mount) = if w.trusted {
                    (g.all_keys.get(&key).copied(), false)
                } else {
                    (g.exposed.get(&key).copied().flatten(), true)
                };
                let Some(id) = found else { return -(g.deny(w, "find", STATUS_BAD_HANDLE) as i64) };
                let st = g.state(w);
                let l = st.next_local;
                st.next_local += 1;
                st.entries.insert(l, Entry { widget: Some(id), tag: KindTag::Container, own: false, mount, cache: Cache::None });
                if mount {
                    st.mounts.insert(key.clone(), l);
                } else {
                    st.keys.insert(key.clone(), l);
                }
                handle_of(w.id, l)
            })?;
            r.set_i64(0, h)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_text")
            .doc(
                "Set the text of a text label, the label of a button or checkbox, or the value of a text input. Status 2 for other widgets."
            )
            .param("widget", T::I64)
            .param("text", T::Str)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, text) = (a.i64(0)?, c.read_str(a.str(1)?)?);
            let st = run(c, &s, |g, w| {
                let (local, e) = match g.lookup(w, "set_text", h, true) {
                    Ok(x) => x,
                    Err(s) => return s,
                };
                if !matches!(e.tag, KindTag::Text | KindTag::Button | KindTag::Checkbox | KindTag::TextInput) {
                    return g.deny(w, "set_text", STATUS_WRONG_KIND);
                }
                if let Some(en) = g.state(w).entries.get_mut(&local)
                    && matches!(en.cache, Cache::Text(_))
                {
                    en.cache = Cache::Text(text.clone());
                }
                g.push(w, Op::Text { local, text });
                STATUS_OK
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "get_text")
            .doc("Copy the text of a text label, the label of a button or checkbox, or the value of a text input (as the module last set it or the user last changed it) into `buf`, as much as fits. Returns the full length in bytes, or a negative status.")
            .param("widget", T::I64)
            .param("buf", T::Bytes)
            .result("len", T::I32),
        move |c, a, r| {
            let (h, buf) = (a.i64(0)?, a.bytes(1)?);
            if buf.ptr > i64::MAX as u64 || buf.len > i64::MAX as u64 {
                return Err(Trap::OutOfBounds);
            }
            let text = run(c, &s, |g, w| match g.lookup(w, "get_text", h, true) {
                Ok((_, e)) => match e.cache {
                    Cache::Text(t) => Ok(t),
                    _ => Err(g.deny(w, "get_text", STATUS_WRONG_KIND)),
                },
                Err(s) => Err(s),
            })?;
            match text {
                Ok(t) => {
                    let n = (buf.len as usize).min(t.len());
                    if n > 0 {
                        c.write_bytes(buf.ptr, &t.as_bytes()[..n])?;
                    }
                    r.set_i32(0, t.len().min(i32::MAX as usize) as i32)?;
                }
                Err(st) => r.set_i32(0, -st)?,
            }
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_value")
            .doc("Set the value of a slider (clamped to its range). Status 2 for other widgets.")
            .param("widget", T::I64)
            .param("value", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, value) = (a.i64(0)?, a.f32(1)?);
            let st = run(c, &s, |g, w| {
                let (local, e) = match g.lookup(w, "set_value", h, true) {
                    Ok(x) => x,
                    Err(s) => return s,
                };
                if e.tag != KindTag::Slider {
                    return g.deny(w, "set_value", STATUS_WRONG_KIND);
                }
                if let Some(en) = g.state(w).entries.get_mut(&local) {
                    en.cache = Cache::F32(value);
                }
                g.push(w, Op::Value { local, value: UiValue::F32(value) });
                STATUS_OK
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "value")
            .doc("The value of a slider as the module last set it or the user last changed it; 0 for a bad handle or another widget.")
            .param("widget", T::I64)
            .result("value", T::F32),
        move |c, a, r| {
            let h = a.i64(0)?;
            let v = run(c, &s, |g, w| match g.lookup(w, "value", h, true) {
                Ok((_, Entry { cache: Cache::F32(v), .. })) => v,
                _ => 0.0,
            })?;
            r.set_f32(0, v)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_checked")
            .doc("Set the state of a checkbox. Status 2 for other widgets.")
            .param("widget", T::I64)
            .param("checked", T::Bool)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, on) = (a.i64(0)?, a.bool(1)?);
            let st = run(c, &s, |g, w| {
                let (local, e) = match g.lookup(w, "set_checked", h, true) {
                    Ok(x) => x,
                    Err(s) => return s,
                };
                if e.tag != KindTag::Checkbox {
                    return g.deny(w, "set_checked", STATUS_WRONG_KIND);
                }
                if let Some(en) = g.state(w).entries.get_mut(&local) {
                    en.cache = Cache::Bool(on);
                }
                g.push(w, Op::Value { local, value: UiValue::Bool(on) });
                STATUS_OK
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "checked")
            .doc("The state of a checkbox as the module last set it or the user last changed it; false for a bad handle or another widget.")
            .param("widget", T::I64)
            .result("checked", T::Bool),
        move |c, a, r| {
            let h = a.i64(0)?;
            let v = run(c, &s, |g, w| matches!(g.lookup(w, "checked", h, true), Ok((_, Entry { cache: Cache::Bool(true), .. }))))?;
            r.set_bool(0, v)?;
            Ok(HostOk::Continue)
        }
    );
    for (name, doc) in [
        ("set_visible", "Show or hide `widget` (and its children)."),
        ("set_enabled", "Enable or disable `widget` (a disabled widget and its children send no signals)."),
        ("set_hover_signals", "Make `widget` send ui.signal kinds 6 and 7 when the pointer enters and leaves it."),
    ] {
        let s = shared.clone();
        let function: &'static str = name;
        reg!(HostFn::new(NS, name).doc(doc).param("widget", T::I64).param("on", T::Bool).result("status", T::I32), move |c, a, r| {
            let (h, on) = (a.i64(0)?, a.bool(1)?);
            let st = run(c, &s, |g, w| {
                status_ok(g.lookup(w, function, h, true).map(|(local, _)| {
                    g.push(
                        w,
                        match function {
                            "set_visible" => Op::Visible { local, on },
                            "set_enabled" => Op::Enabled { local, on },
                            _ => Op::Hover { local, on },
                        },
                    );
                }))
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        });
    }
    for (name, doc) in [
        ("set_class", "Replace the classes of `widget` with the single class `name` (styled by the game's theme)."),
        ("add_class", "Add the class `name` to `widget`."),
        ("remove_class", "Remove the class `name` from `widget`."),
    ] {
        let s = shared.clone();
        let function: &'static str = name;
        reg!(HostFn::new(NS, name).doc(doc).param("widget", T::I64).param("name", T::Str).result("status", T::I32), move |c, a, r| {
            let (h, class) = (a.i64(0)?, c.read_str(a.str(1)?)?);
            let st = run(c, &s, |g, w| {
                status_ok(g.lookup(w, function, h, true).map(|(local, _)| {
                    g.push(
                        w,
                        match function {
                            "set_class" => Op::Classes { local, names: vec![class] },
                            "add_class" => Op::AddClass { local, name: class },
                            _ => Op::RemoveClass { local, name: class },
                        },
                    );
                }))
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        });
    }
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "set_size")
            .doc("Set the width and height of `widget` in logical pixels; a negative value means automatic.")
            .param("widget", T::I64)
            .param("width", T::F32)
            .param("height", T::F32)
            .result("status", T::I32),
        move |c, a, r| {
            let (h, wd, ht) = (a.i64(0)?, a.f32(1)?, a.f32(2)?);
            let st = run(c, &s, |g, w| {
                status_ok(g.lookup(w, "set_size", h, true).map(|(local, _)| {
                    g.push(w, Op::Style { local, change: StyleOp::Size(size_from(wd), size_from(ht)) });
                }))
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        }
    );
    for (name, doc) in [
        ("set_padding", "Set the padding of `widget` (all sides) in logical pixels."),
        ("set_gap", "Set the gap between the children of `widget` in logical pixels."),
        ("set_font_size", "Set the font size of `widget` (inherited by its children) in logical pixels."),
    ] {
        let s = shared.clone();
        let function: &'static str = name;
        reg!(HostFn::new(NS, name).doc(doc).param("widget", T::I64).param("px", T::F32).result("status", T::I32), move |c, a, r| {
            let (h, px) = (a.i64(0)?, a.f32(1)?);
            let st = run(c, &s, |g, w| {
                status_ok(g.lookup(w, function, h, true).map(|(local, _)| {
                    let px = if px.is_finite() { px.clamp(0.0, 4096.0) } else { 0.0 };
                    let change = match function {
                        "set_padding" => StyleOp::Padding(px),
                        "set_gap" => StyleOp::Gap(px),
                        _ => StyleOp::FontSize(px),
                    };
                    g.push(w, Op::Style { local, change });
                }))
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        });
    }
    for (name, doc) in [
        ("set_background", "Set the background colour of `widget` as 0xRRGGBBAA."),
        ("set_text_color", "Set the text colour of `widget` (inherited by its children) as 0xRRGGBBAA."),
    ] {
        let s = shared.clone();
        let function: &'static str = name;
        reg!(HostFn::new(NS, name).doc(doc).param("widget", T::I64).param("rgba", T::I32).result("status", T::I32), move |c, a, r| {
            let (h, rgba) = (a.i64(0)?, a.i32(1)? as u32);
            let st = run(c, &s, |g, w| {
                status_ok(g.lookup(w, function, h, true).map(|(local, _)| {
                    let col = color_from(rgba);
                    let change = if function == "set_background" { StyleOp::Background(col) } else { StyleOp::TextColor(col) };
                    g.push(w, Op::Style { local, change });
                }))
            })?;
            r.set_i32(0, st)?;
            Ok(HostOk::Continue)
        });
    }
    let s = shared.clone();
    reg!(
        HostFn::new(NS, "node_count")
            .doc("How many widgets (layers included) the calling module has right now, counting ones created this frame.")
            .result("count", T::I32),
        move |c, _a, r| {
            let n = run(c, &s, |g, w| g.state(w).owned())?;
            r.set_i32(0, n.min(i32::MAX as usize) as i32)?;
            Ok(HostOk::Continue)
        }
    );

    nine::register(engine, &shared)?;
    Ok(UiScripts { shared })
}

/// Systems of the script side: signals to script events (`INPUT + 12`) and the apply step
/// (`LATE + 15`).
pub(crate) fn add_systems(engine: &mut Engine, scripts: UiScripts) {
    engine.insert_resource(scripts.clone());
    let s = scripts.clone();
    engine
        .add_system(Stage::PreUpdate, move |cx| {
            let signals: Vec<UiSignal> = cx.events::<UiSignal>().iter().cloned().collect();
            if signals.is_empty() {
                return;
            }
            for (module, ev) in s.deliver(&signals, cx.scripting) {
                if let Err(err) = cx.send_script_event_to_now(module, &ev.event, &ev.payload) {
                    global_warn(&format!("[ui] ui.signal not sent: {err}"));
                }
            }
        })
        .order(order::INPUT + 12)
        .name("ui_script_signals");
    engine
        .add_system(Stage::PostUpdate, move |cx| {
            let Some(tree) = cx.resources.get_mut::<UiTree>() else { return };
            scripts.apply(tree, cx.scripting);
        })
        .order(order::LATE + 15)
        .name("ui_scripts_apply");
}
