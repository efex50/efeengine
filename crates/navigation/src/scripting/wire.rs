//! Wire structs (`NavPoint2`, `NavPoint3`, `NavAction2`, `NavAction3`) and little-endian encoding.

use efeengine_core::efevm::{FieldDesc, Prim, StructDesc};
use efeengine_core::prelude::Engine;

use crate::graph::region::ActionKind;
use crate::query::path::{PathAction, PathPoint};
use crate::units::NavPoint;

use super::state::{ERR_OK, OWNER};

/// Wire struct name for a 2D path or nearest-point result.
pub const NAV_POINT2_STRUCT: &str = "NavPoint2";
/// Wire struct name for a 3D path or nearest-point result.
pub const NAV_POINT3_STRUCT: &str = "NavPoint3";
/// Wire struct name for a 2D traversal action record.
pub const NAV_ACTION2_STRUCT: &str = "NavAction2";
/// Wire struct name for a 3D traversal action record.
pub const NAV_ACTION3_STRUCT: &str = "NavAction3";

pub(crate) const POINT_SIZE: usize = 32;
pub(crate) const ACTION2_SIZE: usize = 80;
pub(crate) const ACTION3_SIZE: usize = 64;

/// Registers the four fixed-layout navigation result structs (all align 8, zero implicit padding).
pub(crate) fn register_structs(engine: &mut Engine) -> Result<(), String> {
    let mut p2 = StructDesc::new(NAV_POINT2_STRUCT, POINT_SIZE as u32, 8)
        .doc("Single 2D point returned by nav.point2.")
        .field(FieldDesc::new("position", 0, Prim::F32, 2).with_doc("World-space 2D position."))
        .field(FieldDesc::new("area", 8, Prim::I32, 1).with_doc("Region area ID (0..31)."))
        .field(FieldDesc::new("action", 12, Prim::I32, 1).with_doc("Action index for nav.action2, or -1 if none."))
        .field(FieldDesc::new("status", 16, Prim::I32, 1).with_doc("0 ok, else negative ERR_* code."))
        .field(FieldDesc::new("_pad", 20, Prim::I32, 1))
        .field(FieldDesc::new("link_id", 24, Prim::I64, 1).with_doc("Persistent link ID when action >= 0, else 0."));
    p2.owner = OWNER.to_string();
    engine.register_struct(p2).map_err(|e| e.to_string())?;

    let mut p3 = StructDesc::new(NAV_POINT3_STRUCT, POINT_SIZE as u32, 8)
        .doc("Single 3D point returned by nav.point3.")
        .field(FieldDesc::new("position", 0, Prim::F32, 3).with_doc("World-space 3D position."))
        .field(FieldDesc::new("area", 12, Prim::I32, 1).with_doc("Region area ID (0..31)."))
        .field(FieldDesc::new("action", 16, Prim::I32, 1).with_doc("Action index for nav.action3, or -1 if none."))
        .field(FieldDesc::new("status", 20, Prim::I32, 1).with_doc("0 ok, else negative ERR_* code."))
        .field(FieldDesc::new("link_id", 24, Prim::I64, 1).with_doc("Persistent link ID when action >= 0, else 0."));
    p3.owner = OWNER.to_string();
    engine.register_struct(p3).map_err(|e| e.to_string())?;

    let mut a2 = StructDesc::new(NAV_ACTION2_STRUCT, ACTION2_SIZE as u32, 8)
        .doc("2D traversal action returned by nav.action2.")
        .field(FieldDesc::new("takeoff", 0, Prim::F32, 2).with_doc("Takeoff position."))
        .field(FieldDesc::new("landing", 8, Prim::F32, 2).with_doc("Landing position."))
        .field(FieldDesc::new("velocity", 16, Prim::F32, 2).with_doc("Initial velocity when has_velocity == 1."))
        .field(FieldDesc::new("kind", 24, Prim::I32, 1).with_doc("Action kind (0=Step..8=Custom, -1 on error)."))
        .field(FieldDesc::new("duration_ticks", 28, Prim::I32, 1).with_doc("Duration in fixed ticks (0 if unspecified)."))
        .field(FieldDesc::new("tag", 32, Prim::I32, 1).with_doc("Opaque game-defined tag."))
        .field(FieldDesc::new("status", 36, Prim::I32, 1).with_doc("0 ok, else negative ERR_* code."))
        .field(FieldDesc::new("link_id", 40, Prim::I64, 1).with_doc("Persistent authored link ID."))
        .field(FieldDesc::new("has_velocity", 48, Prim::I32, 1).with_doc("1 when velocity is set, else 0."))
        .field(FieldDesc::new("has_takeoff_interval", 52, Prim::I32, 1).with_doc("1 when takeoff_min/takeoff_max are set, else 0."))
        .field(FieldDesc::new("support_id", 56, Prim::I64, 1).with_doc("Platform support ID (e.g. collider for DropThrough), else 0."))
        .field(
            FieldDesc::new("takeoff_min", 64, Prim::F32, 2).with_doc("Left end of valid takeoff interval when has_takeoff_interval == 1."),
        )
        .field(
            FieldDesc::new("takeoff_max", 72, Prim::F32, 2).with_doc("Right end of valid takeoff interval when has_takeoff_interval == 1."),
        );
    a2.owner = OWNER.to_string();
    engine.register_struct(a2).map_err(|e| e.to_string())?;

    let mut a3 = StructDesc::new(NAV_ACTION3_STRUCT, ACTION3_SIZE as u32, 8)
        .doc("3D traversal action returned by nav.action3.")
        .field(FieldDesc::new("takeoff", 0, Prim::F32, 3).with_doc("Takeoff position."))
        .field(FieldDesc::new("landing", 12, Prim::F32, 3).with_doc("Landing position."))
        .field(FieldDesc::new("velocity", 24, Prim::F32, 3).with_doc("Initial velocity when has_velocity == 1."))
        .field(FieldDesc::new("kind", 36, Prim::I32, 1).with_doc("Action kind (0=Step..8=Custom, -1 on error)."))
        .field(FieldDesc::new("duration_ticks", 40, Prim::I32, 1).with_doc("Duration in fixed ticks (0 if unspecified)."))
        .field(FieldDesc::new("tag", 44, Prim::I32, 1).with_doc("Opaque game-defined tag."))
        .field(FieldDesc::new("link_id", 48, Prim::I64, 1).with_doc("Persistent authored link ID."))
        .field(FieldDesc::new("status", 56, Prim::I32, 1).with_doc("0 ok, else negative ERR_* code."))
        .field(FieldDesc::new("has_velocity", 60, Prim::I32, 1).with_doc("1 when velocity is set, else 0."));
    a3.owner = OWNER.to_string();
    engine.register_struct(a3).map_err(|e| e.to_string())?;

    Ok(())
}

/// Encode [`ActionKind`] as its stable script integer code.
pub(crate) const fn action_kind_to_i32(kind: ActionKind) -> i32 {
    match kind {
        ActionKind::Step => 0,
        ActionKind::Jump => 1,
        ActionKind::Drop => 2,
        ActionKind::DropThrough => 3,
        ActionKind::Ladder => 4,
        ActionKind::Door => 5,
        ActionKind::Lift => 6,
        ActionKind::Teleport => 7,
        ActionKind::Custom => 8,
    }
}

/// Decode a script integer code back into [`ActionKind`].
pub(crate) const fn action_kind_from_i32(raw: i32) -> Option<ActionKind> {
    match raw {
        0 => Some(ActionKind::Step),
        1 => Some(ActionKind::Jump),
        2 => Some(ActionKind::Drop),
        3 => Some(ActionKind::DropThrough),
        4 => Some(ActionKind::Ladder),
        5 => Some(ActionKind::Door),
        6 => Some(ActionKind::Lift),
        7 => Some(ActionKind::Teleport),
        8 => Some(ActionKind::Custom),
        _ => None,
    }
}

pub(crate) fn encode_point2_err(status: i32) -> [u8; POINT_SIZE] {
    let mut buf = [0u8; POINT_SIZE];
    buf[12..16].copy_from_slice(&(-1i32).to_le_bytes());
    buf[16..20].copy_from_slice(&status.to_le_bytes());
    buf
}

pub(crate) fn encode_point2_ok(pos: [f32; 2], area: u8, action: i32, link_id: u64) -> [u8; POINT_SIZE] {
    let mut buf = [0u8; POINT_SIZE];
    buf[0..4].copy_from_slice(&pos[0].to_le_bytes());
    buf[4..8].copy_from_slice(&pos[1].to_le_bytes());
    buf[8..12].copy_from_slice(&i32::from(area).to_le_bytes());
    buf[12..16].copy_from_slice(&action.to_le_bytes());
    buf[16..20].copy_from_slice(&ERR_OK.to_le_bytes());
    buf[24..32].copy_from_slice(&(link_id as i64).to_le_bytes());
    buf
}

pub(crate) fn encode_point2_from_path(pt: &PathPoint, actions: &[PathAction]) -> [u8; POINT_SIZE] {
    let pos = pt.position.as_two().map_or([0.0; 2], |v| v.to_array());
    let (action_idx, link_id) = match pt.action {
        Some(idx) => {
            let link = actions.get(idx as usize).map_or(0, |a| a.link_id);
            (idx as i32, link)
        }
        None => (-1, 0),
    };
    encode_point2_ok(pos, pt.area, action_idx, link_id)
}

pub(crate) fn encode_point3_err(status: i32) -> [u8; POINT_SIZE] {
    let mut buf = [0u8; POINT_SIZE];
    buf[16..20].copy_from_slice(&(-1i32).to_le_bytes());
    buf[20..24].copy_from_slice(&status.to_le_bytes());
    buf
}

pub(crate) fn encode_point3_ok(pos: [f32; 3], area: u8, action: i32, link_id: u64) -> [u8; POINT_SIZE] {
    let mut buf = [0u8; POINT_SIZE];
    buf[0..4].copy_from_slice(&pos[0].to_le_bytes());
    buf[4..8].copy_from_slice(&pos[1].to_le_bytes());
    buf[8..12].copy_from_slice(&pos[2].to_le_bytes());
    buf[12..16].copy_from_slice(&i32::from(area).to_le_bytes());
    buf[16..20].copy_from_slice(&action.to_le_bytes());
    buf[20..24].copy_from_slice(&ERR_OK.to_le_bytes());
    buf[24..32].copy_from_slice(&(link_id as i64).to_le_bytes());
    buf
}

pub(crate) fn encode_point3_from_path(pt: &PathPoint, actions: &[PathAction]) -> [u8; POINT_SIZE] {
    let pos = pt.position.as_three().map_or([0.0; 3], |v| v.to_array());
    let (action_idx, link_id) = match pt.action {
        Some(idx) => {
            let link = actions.get(idx as usize).map_or(0, |a| a.link_id);
            (idx as i32, link)
        }
        None => (-1, 0),
    };
    encode_point3_ok(pos, pt.area, action_idx, link_id)
}

pub(crate) fn encode_action2_err(status: i32) -> [u8; ACTION2_SIZE] {
    let mut buf = [0u8; ACTION2_SIZE];
    buf[24..28].copy_from_slice(&(-1i32).to_le_bytes());
    buf[36..40].copy_from_slice(&status.to_le_bytes());
    buf
}

pub(crate) fn encode_action2_ok(a: &PathAction) -> [u8; ACTION2_SIZE] {
    let mut buf = [0u8; ACTION2_SIZE];
    let takeoff = a.takeoff.as_two().map_or([0.0; 2], |v| v.to_array());
    let landing = a.landing.as_two().map_or([0.0; 2], |v| v.to_array());
    let (vel, has_vel) = match a.initial_velocity {
        Some(NavPoint::Two(v)) => (v.to_array(), 1i32),
        _ => ([0.0; 2], 0i32),
    };
    buf[0..4].copy_from_slice(&takeoff[0].to_le_bytes());
    buf[4..8].copy_from_slice(&takeoff[1].to_le_bytes());
    buf[8..12].copy_from_slice(&landing[0].to_le_bytes());
    buf[12..16].copy_from_slice(&landing[1].to_le_bytes());
    buf[16..20].copy_from_slice(&vel[0].to_le_bytes());
    buf[20..24].copy_from_slice(&vel[1].to_le_bytes());
    buf[24..28].copy_from_slice(&action_kind_to_i32(a.kind).to_le_bytes());
    buf[28..32].copy_from_slice(&(a.duration_ticks as i32).to_le_bytes());
    buf[32..36].copy_from_slice(&(a.user_tag as i32).to_le_bytes());
    buf[36..40].copy_from_slice(&ERR_OK.to_le_bytes());
    buf[40..48].copy_from_slice(&(a.link_id as i64).to_le_bytes());
    buf[48..52].copy_from_slice(&has_vel.to_le_bytes());
    let (has_interval, t_min, t_max) = match a.takeoff_interval {
        Some((NavPoint::Two(mn), NavPoint::Two(mx))) => (1i32, mn.to_array(), mx.to_array()),
        _ => (0i32, [0.0; 2], [0.0; 2]),
    };
    buf[52..56].copy_from_slice(&has_interval.to_le_bytes());
    buf[56..64].copy_from_slice(&(a.support_id as i64).to_le_bytes());
    buf[64..68].copy_from_slice(&t_min[0].to_le_bytes());
    buf[68..72].copy_from_slice(&t_min[1].to_le_bytes());
    buf[72..76].copy_from_slice(&t_max[0].to_le_bytes());
    buf[76..80].copy_from_slice(&t_max[1].to_le_bytes());
    buf
}

pub(crate) fn encode_action3_err(status: i32) -> [u8; ACTION3_SIZE] {
    let mut buf = [0u8; ACTION3_SIZE];
    buf[36..40].copy_from_slice(&(-1i32).to_le_bytes());
    buf[56..60].copy_from_slice(&status.to_le_bytes());
    buf
}

pub(crate) fn encode_action3_ok(a: &PathAction) -> [u8; ACTION3_SIZE] {
    let mut buf = [0u8; ACTION3_SIZE];
    let takeoff = a.takeoff.as_three().map_or([0.0; 3], |v| v.to_array());
    let landing = a.landing.as_three().map_or([0.0; 3], |v| v.to_array());
    let (vel, has_vel) = match a.initial_velocity {
        Some(NavPoint::Three(v)) => (v.to_array(), 1i32),
        _ => ([0.0; 3], 0i32),
    };
    buf[0..4].copy_from_slice(&takeoff[0].to_le_bytes());
    buf[4..8].copy_from_slice(&takeoff[1].to_le_bytes());
    buf[8..12].copy_from_slice(&takeoff[2].to_le_bytes());
    buf[12..16].copy_from_slice(&landing[0].to_le_bytes());
    buf[16..20].copy_from_slice(&landing[1].to_le_bytes());
    buf[20..24].copy_from_slice(&landing[2].to_le_bytes());
    buf[24..28].copy_from_slice(&vel[0].to_le_bytes());
    buf[28..32].copy_from_slice(&vel[1].to_le_bytes());
    buf[32..36].copy_from_slice(&vel[2].to_le_bytes());
    buf[36..40].copy_from_slice(&action_kind_to_i32(a.kind).to_le_bytes());
    buf[40..44].copy_from_slice(&(a.duration_ticks as i32).to_le_bytes());
    buf[44..48].copy_from_slice(&(a.user_tag as i32).to_le_bytes());
    buf[48..56].copy_from_slice(&(a.link_id as i64).to_le_bytes());
    buf[56..60].copy_from_slice(&ERR_OK.to_le_bytes());
    buf[60..64].copy_from_slice(&has_vel.to_le_bytes());
    buf
}
