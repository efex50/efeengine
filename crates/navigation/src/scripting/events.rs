//! Host-only script events emitted by `nav` for navigation agents.

use efeengine_core::ecs::entity_to_bits;
use efeengine_core::efevm::{EventDesc, FieldDesc, Prim, StructDesc};
use efeengine_core::prelude::{Ctx, Engine};
use efeengine_core::scripting::ScriptEvent;

use crate::agents::events::{AgentEvent, NavActionResult};

use super::state::{OWNER, nav_error_to_code};
use super::wire::action_kind_to_i32;

/// Struct name for `nav.action_started`.
pub const NAV_ACTION_STARTED_STRUCT: &str = "NavActionStartedEvent";
/// Struct name for `nav.action_finished`.
pub const NAV_ACTION_FINISHED_STRUCT: &str = "NavActionFinishedEvent";
/// Struct name for `nav.arrived`.
pub const NAV_ARRIVED_STRUCT: &str = "NavArrivedEvent";
/// Struct name for `nav.path_failed`.
pub const NAV_PATH_FAILED_STRUCT: &str = "NavPathFailedEvent";

/// Qualified event name for agent action start.
pub const EV_ACTION_STARTED: &str = "nav.action_started";
/// Qualified event name for agent action finish.
pub const EV_ACTION_FINISHED: &str = "nav.action_finished";
/// Qualified event name for agent arrival.
pub const EV_ARRIVED: &str = "nav.arrived";
/// Qualified event name for agent path failure.
pub const EV_PATH_FAILED: &str = "nav.path_failed";

/// `NavActionFinishedEvent::result`: completed successfully.
pub const ACTION_RESULT_DONE: i32 = 0;
/// `NavActionFinishedEvent::result`: failed or timed out.
pub const ACTION_RESULT_FAILED: i32 = 1;
/// `NavActionFinishedEvent::result`: cancelled (entity, component, goal or map removed).
pub const ACTION_RESULT_CANCELLED: i32 = 2;

const ACTION_EV_SIZE: usize = 48;
const SIMPLE_EV_SIZE: usize = 24;

/// Registers the four `nav` agent event payload structs and event descriptors.
pub(crate) fn register(engine: &mut Engine, ns: &str) -> Result<(), String> {
    let mut started = StructDesc::new(NAV_ACTION_STARTED_STRUCT, ACTION_EV_SIZE as u32, 8)
        .doc("Payload for nav.action_started emitted when an agent reaches an action takeoff.")
        .field(FieldDesc::new("entity", 0, Prim::Entity, 1).with_doc("Agent entity."))
        .field(FieldDesc::new("stable_id", 8, Prim::I64, 1).with_doc("Agent stable_id."))
        .field(FieldDesc::new("serial", 16, Prim::I64, 1).with_doc("Unique serial for nav.finish_action / nav.fail_action."))
        .field(FieldDesc::new("link_id", 24, Prim::I64, 1).with_doc("Persistent authored link ID (0 if unassigned)."))
        .field(FieldDesc::new("kind", 32, Prim::I32, 1).with_doc("ActionKind (0=Step..8=Custom)."))
        .field(FieldDesc::new("user_tag", 36, Prim::I32, 1).with_doc("Opaque game-defined tag."))
        .field(FieldDesc::new("duration_ticks", 40, Prim::I32, 1).with_doc("Expected duration in fixed ticks."))
        .field(FieldDesc::new("_pad", 44, Prim::I32, 1));
    started.owner = OWNER.to_string();
    engine.register_struct(started).map_err(|e| e.to_string())?;
    engine
        .register_event(
            EventDesc::new(ns, "action_started")
                .payload(NAV_ACTION_STARTED_STRUCT)
                .doc("Broadcast when an agent starts a traversal action (host-only)."),
        )
        .map_err(|e| e.to_string())?;

    let mut finished = StructDesc::new(NAV_ACTION_FINISHED_STRUCT, ACTION_EV_SIZE as u32, 8)
        .doc("Payload for nav.action_finished emitted exactly once per nav.action_started.")
        .field(FieldDesc::new("entity", 0, Prim::Entity, 1).with_doc("Agent entity."))
        .field(FieldDesc::new("stable_id", 8, Prim::I64, 1).with_doc("Agent stable_id."))
        .field(FieldDesc::new("serial", 16, Prim::I64, 1).with_doc("Serial matching nav.action_started."))
        .field(FieldDesc::new("link_id", 24, Prim::I64, 1).with_doc("Persistent authored link ID."))
        .field(FieldDesc::new("kind", 32, Prim::I32, 1).with_doc("ActionKind (0=Step..8=Custom)."))
        .field(FieldDesc::new("result", 36, Prim::I32, 1).with_doc("0=Done, 1=Failed, 2=Cancelled."))
        .field(FieldDesc::new("user_tag", 40, Prim::I32, 1).with_doc("Opaque game-defined tag."))
        .field(FieldDesc::new("_pad", 44, Prim::I32, 1));
    finished.owner = OWNER.to_string();
    engine.register_struct(finished).map_err(|e| e.to_string())?;
    engine
        .register_event(
            EventDesc::new(ns, "action_finished")
                .payload(NAV_ACTION_FINISHED_STRUCT)
                .doc("Broadcast when an agent's active traversal action ends (host-only)."),
        )
        .map_err(|e| e.to_string())?;

    let mut arrived = StructDesc::new(NAV_ARRIVED_STRUCT, SIMPLE_EV_SIZE as u32, 8)
        .doc("Payload for nav.arrived emitted once per goal.")
        .field(FieldDesc::new("entity", 0, Prim::Entity, 1).with_doc("Agent entity."))
        .field(FieldDesc::new("stable_id", 8, Prim::I64, 1).with_doc("Agent stable_id."))
        .field(FieldDesc::new("partial", 16, Prim::I32, 1).with_doc("1 if the reached path was partial, else 0."))
        .field(FieldDesc::new("_pad", 20, Prim::I32, 1));
    arrived.owner = OWNER.to_string();
    engine.register_struct(arrived).map_err(|e| e.to_string())?;
    engine
        .register_event(
            EventDesc::new(ns, "arrived").payload(NAV_ARRIVED_STRUCT).doc("Broadcast once when an agent reaches its goal (host-only)."),
        )
        .map_err(|e| e.to_string())?;

    let mut failed = StructDesc::new(NAV_PATH_FAILED_STRUCT, SIMPLE_EV_SIZE as u32, 8)
        .doc("Payload for nav.path_failed emitted once per goal.")
        .field(FieldDesc::new("entity", 0, Prim::Entity, 1).with_doc("Agent entity."))
        .field(FieldDesc::new("stable_id", 8, Prim::I64, 1).with_doc("Agent stable_id."))
        .field(FieldDesc::new("reason", 16, Prim::I32, 1).with_doc("Negative ERR_* reason code."))
        .field(FieldDesc::new("_pad", 20, Prim::I32, 1));
    failed.owner = OWNER.to_string();
    engine.register_struct(failed).map_err(|e| e.to_string())?;
    engine
        .register_event(
            EventDesc::new(ns, "path_failed").payload(NAV_PATH_FAILED_STRUCT).doc("Broadcast once when an agent path fails (host-only)."),
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Marks all `nav` agent events as host-only so scripts attempting to send them trap.
pub(crate) fn mark_host_only(engine: &mut Engine) {
    let s = engine.scripting_mut();
    for ev in [EV_ACTION_STARTED, EV_ACTION_FINISHED, EV_ARRIVED, EV_PATH_FAILED] {
        s.set_host_only_event(ev);
    }
}

/// Forwards fixed-tick agent events directly into `Events<ScriptEvent>`.
pub(crate) fn emit_agent_events(cx: &mut Ctx<'_>, events: &[AgentEvent]) {
    let mut out = Vec::with_capacity(events.len());
    for ev in events {
        match *ev {
            AgentEvent::ActionStarted(e) => {
                let mut buf = [0u8; ACTION_EV_SIZE];
                buf[0..8].copy_from_slice(&entity_to_bits(e.entity).to_le_bytes());
                buf[8..16].copy_from_slice(&(e.stable_id as i64).to_le_bytes());
                buf[16..24].copy_from_slice(&(e.serial as i64).to_le_bytes());
                buf[24..32].copy_from_slice(&(e.action.link_id as i64).to_le_bytes());
                buf[32..36].copy_from_slice(&action_kind_to_i32(e.action.kind).to_le_bytes());
                buf[36..40].copy_from_slice(&(e.action.user_tag as i32).to_le_bytes());
                buf[40..44].copy_from_slice(&(e.action.duration_ticks as i32).to_le_bytes());
                out.push(ScriptEvent { event: EV_ACTION_STARTED.to_string(), payload: buf.to_vec() });
            }
            AgentEvent::ActionFinished(e) => {
                let res_code = match e.result {
                    NavActionResult::Done => ACTION_RESULT_DONE,
                    NavActionResult::Failed => ACTION_RESULT_FAILED,
                    NavActionResult::Cancelled => ACTION_RESULT_CANCELLED,
                };
                let mut buf = [0u8; ACTION_EV_SIZE];
                buf[0..8].copy_from_slice(&entity_to_bits(e.entity).to_le_bytes());
                buf[8..16].copy_from_slice(&(e.stable_id as i64).to_le_bytes());
                buf[16..24].copy_from_slice(&(e.serial as i64).to_le_bytes());
                buf[24..32].copy_from_slice(&(e.link_id as i64).to_le_bytes());
                buf[32..36].copy_from_slice(&action_kind_to_i32(e.kind).to_le_bytes());
                buf[36..40].copy_from_slice(&res_code.to_le_bytes());
                buf[40..44].copy_from_slice(&(e.user_tag as i32).to_le_bytes());
                out.push(ScriptEvent { event: EV_ACTION_FINISHED.to_string(), payload: buf.to_vec() });
            }
            AgentEvent::Arrived(e) => {
                let mut buf = [0u8; SIMPLE_EV_SIZE];
                buf[0..8].copy_from_slice(&entity_to_bits(e.entity).to_le_bytes());
                buf[8..16].copy_from_slice(&(e.stable_id as i64).to_le_bytes());
                buf[16..20].copy_from_slice(&i32::from(e.partial).to_le_bytes());
                out.push(ScriptEvent { event: EV_ARRIVED.to_string(), payload: buf.to_vec() });
            }
            AgentEvent::PathFailed(e) => {
                let mut buf = [0u8; SIMPLE_EV_SIZE];
                buf[0..8].copy_from_slice(&entity_to_bits(e.entity).to_le_bytes());
                buf[8..16].copy_from_slice(&(e.stable_id as i64).to_le_bytes());
                buf[16..20].copy_from_slice(&nav_error_to_code(e.reason).to_le_bytes());
                out.push(ScriptEvent { event: EV_PATH_FAILED.to_string(), payload: buf.to_vec() });
            }
            AgentEvent::Error(_) => {}
        }
    }
    if !out.is_empty() {
        cx.send_batch_now(out);
    }
}
