//! Agent steering, state and action completion host functions under `nav`.

use efeengine_core::efevm::{ApiType as T, FieldDesc, HostFn, HostOk, Prim, StructDesc};
use efeengine_core::prelude::Engine;

use crate::agents::FollowerState;
use crate::units::NavPoint;

use super::state::{
    ERR_DENIED, ERR_INVALID_ARG, ERR_INVALID_HANDLE, ERR_OK, ERR_UNAVAILABLE, ERR_WRONG_DIMENSION, NS, NavCmd, NavScripts,
    OUT_STRUCT_PARAM, OWNER, run,
};
use super::wire::action_kind_to_i32;

/// Wire struct name for 2D agent steering returned by `nav.agent_steering2`.
pub const NAV_STEERING2_STRUCT: &str = "NavSteering2";
/// Wire struct name for 3D agent steering returned by `nav.agent_steering3`.
pub const NAV_STEERING3_STRUCT: &str = "NavSteering3";

/// `nav.agent_state`: idle (no goal).
pub const AGENT_IDLE: i32 = 0;
/// `nav.agent_state`: waiting for a path request.
pub const AGENT_WAITING: i32 = 1;
/// `nav.agent_state`: following a valid path.
pub const AGENT_MOVING: i32 = 2;
/// `nav.agent_state`: stopped at an action takeoff.
pub const AGENT_ACTING: i32 = 3;
/// `nav.agent_state`: arrived at the goal (or partial endpoint).
pub const AGENT_ARRIVED: i32 = 4;
/// `nav.agent_state`: last path request returned `NoPath`.
pub const AGENT_BLOCKED: i32 = 5;
/// `nav.agent_state`: invalid configuration, missing map or failed search.
pub const AGENT_FAILED: i32 = 6;

const STEERING2_SIZE: usize = 40;
const STEERING3_SIZE: usize = 48;

pub(crate) const fn follower_state_to_i32(state: FollowerState) -> i32 {
    match state {
        FollowerState::Idle => AGENT_IDLE,
        FollowerState::Waiting => AGENT_WAITING,
        FollowerState::Moving => AGENT_MOVING,
        FollowerState::Acting => AGENT_ACTING,
        FollowerState::Arrived => AGENT_ARRIVED,
        FollowerState::Blocked => AGENT_BLOCKED,
        FollowerState::Failed(_) => AGENT_FAILED,
    }
}

fn encode_steering2_err(status: i32) -> [u8; STEERING2_SIZE] {
    let mut buf = [0u8; STEERING2_SIZE];
    buf[28..32].copy_from_slice(&(-1i32).to_le_bytes());
    buf[36..40].copy_from_slice(&status.to_le_bytes());
    buf
}

fn encode_steering3_err(status: i32) -> [u8; STEERING3_SIZE] {
    let mut buf = [0u8; STEERING3_SIZE];
    buf[36..40].copy_from_slice(&(-1i32).to_le_bytes());
    buf[44..48].copy_from_slice(&status.to_le_bytes());
    buf
}

/// Registers `NavSteering2`, `NavSteering3` and the agent host functions in `nav`.
pub(crate) fn register(engine: &mut Engine, scripts: &NavScripts) -> Result<(), String> {
    let mut s2 = StructDesc::new(NAV_STEERING2_STRUCT, STEERING2_SIZE as u32, 8)
        .doc("2D steering instruction returned by nav.agent_steering2.")
        .field(FieldDesc::new("target", 0, Prim::F32, 2).with_doc("World-space 2D target position."))
        .field(FieldDesc::new("direction", 8, Prim::F32, 2).with_doc("Unit direction vector, or zero when standing."))
        .field(FieldDesc::new("action_serial", 16, Prim::I64, 1).with_doc("Active action serial when has_action == 1."))
        .field(FieldDesc::new("remaining", 24, Prim::F32, 1).with_doc("Remaining distance along the path corridor."))
        .field(FieldDesc::new("action_kind", 28, Prim::I32, 1).with_doc("ActionKind when has_action == 1, else -1."))
        .field(FieldDesc::new("has_action", 32, Prim::I32, 1).with_doc("1 while Acting, else 0."))
        .field(FieldDesc::new("status", 36, Prim::I32, 1).with_doc("0 ok, else negative ERR_* code."));
    s2.owner = OWNER.to_string();
    engine.register_struct(s2).map_err(|e| e.to_string())?;

    let mut s3 = StructDesc::new(NAV_STEERING3_STRUCT, STEERING3_SIZE as u32, 8)
        .doc("3D steering instruction returned by nav.agent_steering3.")
        .field(FieldDesc::new("target", 0, Prim::F32, 3).with_doc("World-space 3D target position."))
        .field(FieldDesc::new("direction", 12, Prim::F32, 3).with_doc("Unit direction vector, or zero when standing."))
        .field(FieldDesc::new("action_serial", 24, Prim::I64, 1).with_doc("Active action serial when has_action == 1."))
        .field(FieldDesc::new("remaining", 32, Prim::F32, 1).with_doc("Remaining distance along the path corridor."))
        .field(FieldDesc::new("action_kind", 36, Prim::I32, 1).with_doc("ActionKind when has_action == 1, else -1."))
        .field(FieldDesc::new("has_action", 40, Prim::I32, 1).with_doc("1 while Acting, else 0."))
        .field(FieldDesc::new("status", 44, Prim::I32, 1).with_doc("0 ok, else negative ERR_* code."));
    s3.owner = OWNER.to_string();
    engine.register_struct(s3).map_err(|e| e.to_string())?;

    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "agent_state")
            .doc("Return an agent's state (0=Idle, 1=Waiting, 2=Moving, 3=Acting, 4=Arrived, 5=Blocked, 6=Failed) or negative ERR_*.")
            .param("entity", T::Entity)
            .result("state", T::I32),
        move |c, a, r| {
            let ent = a.entity(0)?;
            let out = run(c, &sc.shared, |g, w| {
                if let Err(code) = g.reserve_read(w, "agent_state") {
                    return code;
                }
                let snap = sc.snap_read();
                if !snap.active || !snap.agents_active {
                    return ERR_UNAVAILABLE;
                }
                let bits = ent;
                match snap.agents.get(&bits) {
                    Some(ag) => follower_state_to_i32(ag.state),
                    None => ERR_INVALID_HANDLE,
                }
            })?;
            r.set_i32(0, out)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "agent_steering2")
            .doc("Read the latest 2D steering instruction for a navigation agent entity.")
            .param("entity", T::Entity)
            .param(OUT_STRUCT_PARAM, T::Struct(NAV_STEERING2_STRUCT.to_string())),
        move |c, a, _| {
            let (ent, out_ptr) = (a.entity(0)?, a.ptr(1)?);
            let bytes: [u8; STEERING2_SIZE] = run(c, &sc.shared, |g, w| {
                if let Err(code) = g.reserve_read(w, "agent_steering2") {
                    return encode_steering2_err(code);
                }
                let snap = sc.snap_read();
                if !snap.active || !snap.agents_active {
                    return encode_steering2_err(ERR_UNAVAILABLE);
                }
                let Some(ag) = snap.agents.get(&ent) else {
                    return encode_steering2_err(ERR_INVALID_HANDLE);
                };
                let (NavPoint::Two(tgt), NavPoint::Two(dir)) = (ag.steering.target, ag.steering.direction) else {
                    return encode_steering2_err(ERR_WRONG_DIMENSION);
                };
                let mut buf = [0u8; STEERING2_SIZE];
                buf[0..4].copy_from_slice(&tgt.x.to_le_bytes());
                buf[4..8].copy_from_slice(&tgt.y.to_le_bytes());
                buf[8..12].copy_from_slice(&dir.x.to_le_bytes());
                buf[12..16].copy_from_slice(&dir.y.to_le_bytes());
                let (serial, kind, has) = match ag.steering.action {
                    Some(act) => (act.serial as i64, action_kind_to_i32(act.action.kind), 1i32),
                    None => (0i64, -1i32, 0i32),
                };
                buf[16..24].copy_from_slice(&serial.to_le_bytes());
                buf[24..28].copy_from_slice(&ag.steering.remaining_distance.to_le_bytes());
                buf[28..32].copy_from_slice(&kind.to_le_bytes());
                buf[32..36].copy_from_slice(&has.to_le_bytes());
                buf[36..40].copy_from_slice(&ERR_OK.to_le_bytes());
                buf
            })?;
            c.write_bytes(out_ptr, &bytes)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "agent_steering3")
            .doc("Read the latest 3D steering instruction for a navigation agent entity.")
            .param("entity", T::Entity)
            .param(OUT_STRUCT_PARAM, T::Struct(NAV_STEERING3_STRUCT.to_string())),
        move |c, a, _| {
            let (ent, out_ptr) = (a.entity(0)?, a.ptr(1)?);
            let bytes: [u8; STEERING3_SIZE] = run(c, &sc.shared, |g, w| {
                if let Err(code) = g.reserve_read(w, "agent_steering3") {
                    return encode_steering3_err(code);
                }
                let snap = sc.snap_read();
                if !snap.active || !snap.agents_active {
                    return encode_steering3_err(ERR_UNAVAILABLE);
                }
                let Some(ag) = snap.agents.get(&ent) else {
                    return encode_steering3_err(ERR_INVALID_HANDLE);
                };
                let (NavPoint::Three(tgt), NavPoint::Three(dir)) = (ag.steering.target, ag.steering.direction) else {
                    return encode_steering3_err(ERR_WRONG_DIMENSION);
                };
                let mut buf = [0u8; STEERING3_SIZE];
                buf[0..4].copy_from_slice(&tgt.x.to_le_bytes());
                buf[4..8].copy_from_slice(&tgt.y.to_le_bytes());
                buf[8..12].copy_from_slice(&tgt.z.to_le_bytes());
                buf[12..16].copy_from_slice(&dir.x.to_le_bytes());
                buf[16..20].copy_from_slice(&dir.y.to_le_bytes());
                buf[20..24].copy_from_slice(&dir.z.to_le_bytes());
                let (serial, kind, has) = match ag.steering.action {
                    Some(act) => (act.serial as i64, action_kind_to_i32(act.action.kind), 1i32),
                    None => (0i64, -1i32, 0i32),
                };
                buf[24..32].copy_from_slice(&serial.to_le_bytes());
                buf[32..36].copy_from_slice(&ag.steering.remaining_distance.to_le_bytes());
                buf[36..40].copy_from_slice(&kind.to_le_bytes());
                buf[40..44].copy_from_slice(&has.to_le_bytes());
                buf[44..48].copy_from_slice(&ERR_OK.to_le_bytes());
                buf
            })?;
            c.write_bytes(out_ptr, &bytes)?;
            Ok(HostOk::Continue)
        }
    );

    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "finish_action")
            .doc("Finish an agent's active traversal action by serial. Trusted game scripts only.")
            .param("entity", T::Entity)
            .param("serial", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let (ent, serial) = (a.entity(0)?, a.i64(1)?);
            let out = run(c, &sc.shared, |g, w| {
                if !w.trusted {
                    return g.deny(w, "finish_action", ERR_DENIED);
                }
                if serial <= 0 {
                    return g.deny(w, "finish_action", ERR_INVALID_ARG);
                }
                if let Err(code) = g.reserve_cmd(w, "finish_action") {
                    return code;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::FinishAction { entity_bits: ent, serial: serial as u64 }) {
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
        HostFn::new(NS, "fail_action")
            .doc("Fail an agent's active traversal action by serial and trigger a replan. Trusted game scripts only.")
            .param("entity", T::Entity)
            .param("serial", T::I64)
            .result("status", T::I32),
        move |c, a, r| {
            let (ent, serial) = (a.entity(0)?, a.i64(1)?);
            let out = run(c, &sc.shared, |g, w| {
                if !w.trusted {
                    return g.deny(w, "fail_action", ERR_DENIED);
                }
                if serial <= 0 {
                    return g.deny(w, "fail_action", ERR_INVALID_ARG);
                }
                if let Err(code) = g.reserve_cmd(w, "fail_action") {
                    return code;
                }
                if let Err(code) = g.push_cmd(w, NavCmd::FailAction { entity_bits: ent, serial: serial as u64 }) {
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
