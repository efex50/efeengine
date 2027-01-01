//! Result reading, validation, cancellation and handle release host functions in `nav`.

use efeengine_core::efevm::{ApiType as T, HostFn, HostOk};
use efeengine_core::prelude::Engine;

use crate::units::NavMode;

use super::queries::{check_request_slot, read_published_req};
use super::state::{
    ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_NOT_READY, ERR_OK, ERR_WRONG_DIMENSION, KIND_REQUEST, NS, NavCmd, NavScripts,
    OUT_STRUCT_PARAM, PublishedPayload, STATUS_CANCELLED, STATUS_COMPLETE, STATUS_PARTIAL, STATUS_PENDING, VALID_BLOCKED,
    VALID_CURSOR_OUT_OF_RANGE, VALID_MAP_REMOVED, VALID_OK, VALID_STALE, run,
};
use super::wire::{
    ACTION2_SIZE, ACTION3_SIZE, NAV_ACTION2_STRUCT, NAV_ACTION3_STRUCT, NAV_POINT2_STRUCT, NAV_POINT3_STRUCT, POINT_SIZE,
    encode_action2_err, encode_action2_ok, encode_action3_err, encode_action3_ok, encode_point2_err, encode_point2_from_path,
    encode_point2_ok, encode_point3_err, encode_point3_from_path, encode_point3_ok,
};

/// Registers result reading, validation, cancel and release host functions in `nav`.
pub(crate) fn register(engine: &mut Engine, scripts: &NavScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let pt2 = || T::Struct(NAV_POINT2_STRUCT.to_string());
    let pt3 = || T::Struct(NAV_POINT3_STRUCT.to_string());
    let act2 = || T::Struct(NAV_ACTION2_STRUCT.to_string());
    let act3 = || T::Struct(NAV_ACTION3_STRUCT.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "status")
            .doc("Status of a request: 0 pending, 1 complete, 2 partial, 3 no path, 4 cancelled, 5 stale, 6 failed, or negative ERR_*.")
            .param("request", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| match read_published_req(g, &sc, w, req, "status") {
                Ok((_, true)) => STATUS_CANCELLED,
                Ok((p, false)) => p.status,
                Err(code) => code,
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "reason")
            .doc("Specific terminal reason: 0 none, 1..3 partial reasons, or negative ERR_* code.")
            .param("request", T::I64)
            .result("reason", T::I32),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| match read_published_req(g, &sc, w, req, "reason") {
                Ok((_, true)) => 0,
                Ok((p, false)) => p.reason,
                Err(code) => code,
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "count")
            .doc("Number of result points for a completed/partial request (0 or 1 for nearest), or negative ERR_*.")
            .param("request", T::I64)
            .result("count", T::I32),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| match read_published_req(g, &sc, w, req, "count") {
                Ok((_, true)) => ERR_NOT_READY,
                Ok((p, false)) => match &p.payload {
                    Some(PublishedPayload::Path(path)) => path.points().len() as i32,
                    Some(PublishedPayload::Nearest(Some(_))) => 1,
                    Some(PublishedPayload::Nearest(None)) => 0,
                    None if p.status == STATUS_PENDING => ERR_NOT_READY,
                    None => 0,
                },
                Err(code) => code,
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "action_count")
            .doc("Number of traversal actions on a completed/partial path request, or negative ERR_*.")
            .param("request", T::I64)
            .result("count", T::I32),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| match read_published_req(g, &sc, w, req, "action_count") {
                Ok((_, true)) => ERR_NOT_READY,
                Ok((p, false)) => match &p.payload {
                    Some(PublishedPayload::Path(path)) => path.actions().len() as i32,
                    Some(PublishedPayload::Nearest(_)) => 0,
                    None if p.status == STATUS_PENDING => ERR_NOT_READY,
                    None => 0,
                },
                Err(code) => code,
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "cost")
            .doc("Total geometric length of a completed/partial path in world units, or -1.0 if unavailable.")
            .param("request", T::I64)
            .result("cost", T::F64),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| match read_published_req(g, &sc, w, req, "cost") {
                Ok((_, true)) => -1.0,
                Ok((p, false)) => match &p.payload {
                    Some(PublishedPayload::Path(path)) => f64::from(path.length),
                    Some(PublishedPayload::Nearest(Some(loc))) => f64::from(loc.distance),
                    _ => -1.0,
                },
                Err(_) => -1.0,
            })?;
            r.set_f64(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "point2")
            .doc("Read one 2D path or nearest-point entry by index.")
            .param("request", T::I64)
            .param("index", T::I32)
            .param(OUT_STRUCT_PARAM, pt2()),
        move |c, a, _| {
            let (req, idx, out_ptr) = (a.i64(0)?, a.i32(1)?, a.ptr(2)?);
            let bytes: [u8; POINT_SIZE] = run(c, &sc.shared, |g, w| {
                let (p, cancelled) = match read_published_req(g, &sc, w, req, "point2") {
                    Ok(v) => v,
                    Err(code) => return encode_point2_err(code),
                };
                if cancelled || p.status == STATUS_PENDING {
                    return encode_point2_err(ERR_NOT_READY);
                }
                if !p.mode.is_2d() {
                    return encode_point2_err(ERR_WRONG_DIMENSION);
                }
                if idx < 0 {
                    return encode_point2_err(ERR_INVALID_ARG);
                }
                match &p.payload {
                    Some(PublishedPayload::Path(path)) => match path.points().get(idx as usize) {
                        Some(pt) => encode_point2_from_path(pt, path.actions()),
                        None => encode_point2_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                    },
                    Some(PublishedPayload::Nearest(Some(loc))) if idx == 0 => {
                        let pos = loc.point.as_two().map_or([0.0; 2], |v| v.to_array());
                        encode_point2_ok(pos, loc.area, -1, 0)
                    }
                    Some(PublishedPayload::Nearest(_)) => encode_point2_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                    None => encode_point2_err(ERR_NOT_READY),
                }
            })?;
            c.write_bytes(out_ptr, &bytes)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "point3")
            .doc("Read one 3D path or nearest-point entry by index.")
            .param("request", T::I64)
            .param("index", T::I32)
            .param(OUT_STRUCT_PARAM, pt3()),
        move |c, a, _| {
            let (req, idx, out_ptr) = (a.i64(0)?, a.i32(1)?, a.ptr(2)?);
            let bytes: [u8; POINT_SIZE] = run(c, &sc.shared, |g, w| {
                let (p, cancelled) = match read_published_req(g, &sc, w, req, "point3") {
                    Ok(v) => v,
                    Err(code) => return encode_point3_err(code),
                };
                if cancelled || p.status == STATUS_PENDING {
                    return encode_point3_err(ERR_NOT_READY);
                }
                if p.mode != NavMode::Ground3D {
                    return encode_point3_err(ERR_WRONG_DIMENSION);
                }
                if idx < 0 {
                    return encode_point3_err(ERR_INVALID_ARG);
                }
                match &p.payload {
                    Some(PublishedPayload::Path(path)) => match path.points().get(idx as usize) {
                        Some(pt) => encode_point3_from_path(pt, path.actions()),
                        None => encode_point3_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                    },
                    Some(PublishedPayload::Nearest(Some(loc))) if idx == 0 => {
                        let pos = loc.point.as_three().map_or([0.0; 3], |v| v.to_array());
                        encode_point3_ok(pos, loc.area, -1, 0)
                    }
                    Some(PublishedPayload::Nearest(_)) => encode_point3_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                    None => encode_point3_err(ERR_NOT_READY),
                }
            })?;
            c.write_bytes(out_ptr, &bytes)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "action2")
            .doc("Read one 2D traversal action entry by index (from NavPoint2.action).")
            .param("request", T::I64)
            .param("index", T::I32)
            .param(OUT_STRUCT_PARAM, act2()),
        move |c, a, _| {
            let (req, idx, out_ptr) = (a.i64(0)?, a.i32(1)?, a.ptr(2)?);
            let bytes: [u8; ACTION2_SIZE] = run(c, &sc.shared, |g, w| {
                let (p, cancelled) = match read_published_req(g, &sc, w, req, "action2") {
                    Ok(v) => v,
                    Err(code) => return encode_action2_err(code),
                };
                if cancelled || p.status == STATUS_PENDING {
                    return encode_action2_err(ERR_NOT_READY);
                }
                if !p.mode.is_2d() {
                    return encode_action2_err(ERR_WRONG_DIMENSION);
                }
                if idx < 0 {
                    return encode_action2_err(ERR_INVALID_ARG);
                }
                match &p.payload {
                    Some(PublishedPayload::Path(path)) => match path.actions().get(idx as usize) {
                        Some(act) => encode_action2_ok(act),
                        None => encode_action2_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                    },
                    _ => encode_action2_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                }
            })?;
            c.write_bytes(out_ptr, &bytes)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "action3")
            .doc("Read one 3D traversal action entry by index (from NavPoint3.action).")
            .param("request", T::I64)
            .param("index", T::I32)
            .param(OUT_STRUCT_PARAM, act3()),
        move |c, a, _| {
            let (req, idx, out_ptr) = (a.i64(0)?, a.i32(1)?, a.ptr(2)?);
            let bytes: [u8; ACTION3_SIZE] = run(c, &sc.shared, |g, w| {
                let (p, cancelled) = match read_published_req(g, &sc, w, req, "action3") {
                    Ok(v) => v,
                    Err(code) => return encode_action3_err(code),
                };
                if cancelled || p.status == STATUS_PENDING {
                    return encode_action3_err(ERR_NOT_READY);
                }
                if p.mode != NavMode::Ground3D {
                    return encode_action3_err(ERR_WRONG_DIMENSION);
                }
                if idx < 0 {
                    return encode_action3_err(ERR_INVALID_ARG);
                }
                match &p.payload {
                    Some(PublishedPayload::Path(path)) => match path.actions().get(idx as usize) {
                        Some(act) => encode_action3_ok(act),
                        None => encode_action3_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                    },
                    _ => encode_action3_err(super::state::ERR_INDEX_OUT_OF_RANGE),
                }
            })?;
            c.write_bytes(out_ptr, &bytes)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "valid")
            .doc("Check whether a completed path and cursor remain valid: 0 valid, 1 stale, 2 map removed, 3 cursor out of range, 4 blocked, or negative ERR_*.")
            .param("request", T::I64)
            .param("cursor", T::I32)
            .result("validity", T::I32),
        move |c, a, r| {
            let (req, cursor) = (a.i64(0)?, a.i32(1)?);
            let out = run(c, &sc.shared, |g, w| {
                let (p, cancelled) = match read_published_req(g, &sc, w, req, "valid") {
                    Ok(v) => v,
                    Err(code) => return code,
                };
                if cancelled || (p.status != STATUS_COMPLETE && p.status != STATUS_PARTIAL) {
                    return ERR_NOT_READY;
                }
                if cursor < 0 {
                    return ERR_INVALID_ARG;
                }
                let snap = sc.snap_read();
                let Some(&live_rev) = snap.live_revisions.get(&p.map) else {
                    return VALID_MAP_REMOVED;
                };
                if live_rev != p.map_revision {
                    return VALID_STALE;
                }
                match &p.payload {
                    Some(PublishedPayload::Path(path)) => {
                        if (cursor as usize) >= path.points().len() {
                            VALID_CURSOR_OUT_OF_RANGE
                        } else if let Some(map_snap) = snap.live_snapshots.get(&p.map)
                            && let Some(ov) = map_snap.overlay()
                            && crate::runtime::overlay::path_is_blocked(path, cursor as usize, map_snap.mesh(), ov)
                        {
                            VALID_BLOCKED
                        } else {
                            VALID_OK
                        }
                    }
                    Some(PublishedPayload::Nearest(Some(_))) => {
                        if (cursor as usize) >= 1 { VALID_CURSOR_OUT_OF_RANGE } else { VALID_OK }
                    }
                    _ => VALID_CURSOR_OUT_OF_RANGE,
                }
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "cancel")
            .doc("Cancel a pending request owned by the caller. Returns 0 or negative ERR_*.")
            .param("request", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                let Some(h) = g.validate_owner_handle(w, req, KIND_REQUEST) else {
                    return g.deny(w, "cancel", ERR_INVALID_HANDLE);
                };
                if let Err(code) = g.reserve_cmd(w, "cancel") {
                    return code;
                }
                let valid = check_request_slot(g, w, req).is_some();
                if !valid {
                    return g.deny(w, "cancel", ERR_INVALID_HANDLE);
                }
                if let Some(st) = g.mods.get_mut(&w.id)
                    && let Some(slot) = st.requests.get_mut(h.slot as usize)
                    && slot.published.status == STATUS_PENDING
                {
                    slot.cancelled = true;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::CancelRequest { req_slot: h.slot, req_gen: h.generation }) {
                    return code;
                }
                ERR_OK
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "release")
            .doc("Cancel (if pending) and release a request handle, reclaiming quota and retained bytes.")
            .param("request", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let req = a.i64(0)?;
            let out = run(c, &sc.shared, |g, w| {
                let Some(h) = g.validate_owner_handle(w, req, KIND_REQUEST) else {
                    return g.deny(w, "release", ERR_INVALID_HANDLE);
                };
                if let Err(code) = g.reserve_cmd(w, "release") {
                    return code;
                }
                let valid = check_request_slot(g, w, req).is_some();
                if !valid {
                    return g.deny(w, "release", ERR_INVALID_HANDLE);
                }
                if let Some(st) = g.mods.get_mut(&w.id)
                    && let Some(slot) = st.requests.get_mut(h.slot as usize)
                {
                    slot.releasing = true;
                    slot.cancelled = true;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::ReleaseRequest { req_slot: h.slot, req_gen: h.generation }) {
                    return code;
                }
                ERR_OK
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
