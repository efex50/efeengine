//! Immediate spatial queries and physics state reads over the lent `Physics3D` resource.
//!
//! Queries never copy the physics world: `Physics3DPlugin` moves `Physics3D` into
//! [`Physics3DScripts::lent`] right before `order::SCRIPTS` in `Stage::Update` and returns it
//! right after, so parallel script lanes take shared `RwLock::read` guards concurrently.

use efeengine_core::ecs::{entity_from_bits, entity_to_bits};
use efeengine_core::efevm::{ApiType as T, FieldDesc, HostFn, HostOk, Prim, StructDesc};
use efeengine_core::hecs::Entity;
use efeengine_core::math::{Quat, Vec3};
use efeengine_core::prelude::Engine;

use crate::components::{ColliderShape3D, CollisionGroups3D};
use crate::query::QueryFilter3D;

use super::state::{
    BUKE_VEC3_STRUCT, MAX_OVERLAP_RESULTS, NS, OUT_STRUCT_PARAM, OWNER, Physics3DScripts, RAY_HIT_STRUCT, STATUS_BAD_ARG,
    STATUS_BAD_ENTITY, STATUS_OK, STATUS_UNAVAILABLE, alive_entity, read_buke_vec3, run, valid_dir, valid_group_mask, who,
    with_lent_physics, write_buke_vec3,
};

const RAY_HIT_SIZE: usize = 48;

#[derive(Clone, Copy, Debug)]
struct RayHitData {
    entity: u64,
    point: Vec3,
    normal: Vec3,
    distance: f32,
    status: i32,
    hit: bool,
    sensor: bool,
}

impl RayHitData {
    fn miss(status: i32) -> Self {
        Self { entity: 0, point: Vec3::ZERO, normal: Vec3::ZERO, distance: 0.0, status, hit: false, sensor: false }
    }

    fn to_bytes(self) -> [u8; RAY_HIT_SIZE] {
        let mut buf = [0u8; RAY_HIT_SIZE];
        buf[0..8].copy_from_slice(&self.entity.to_le_bytes());
        buf[8..12].copy_from_slice(&self.point.x.to_le_bytes());
        buf[12..16].copy_from_slice(&self.point.y.to_le_bytes());
        buf[16..20].copy_from_slice(&self.point.z.to_le_bytes());
        buf[20..24].copy_from_slice(&self.normal.x.to_le_bytes());
        buf[24..28].copy_from_slice(&self.normal.y.to_le_bytes());
        buf[28..32].copy_from_slice(&self.normal.z.to_le_bytes());
        buf[32..36].copy_from_slice(&self.distance.to_le_bytes());
        buf[36..40].copy_from_slice(&self.status.to_le_bytes());
        buf[40] = u8::from(self.hit);
        buf[41] = u8::from(self.sensor);
        buf
    }
}

/// Registers the `RayHit` result struct (size 48, align 8, zero implicit padding).
pub(crate) fn register_structs(engine: &mut Engine) -> Result<(), String> {
    let mut desc = StructDesc::new(RAY_HIT_STRUCT, RAY_HIT_SIZE as u32, 8)
        .doc("Result of physics3d.cast_ray, cast_ray_groups, or cast_ball.")
        .field(FieldDesc::new("entity", 0, Prim::Entity, 1).with_doc("Hit collider entity (0 on miss)."))
        .field(FieldDesc::new("point", 8, Prim::F32, 3).with_doc("World-space hit point."))
        .field(FieldDesc::new("normal", 20, Prim::F32, 3).with_doc("World-space outward surface normal."))
        .field(FieldDesc::new("distance", 32, Prim::F32, 1).with_doc("Distance along the normalized direction (meters)."))
        .field(FieldDesc::new("status", 36, Prim::I32, 1).with_doc("0 ok (hit or miss), else a STATUS_* code."))
        .field(FieldDesc::new("hit", 40, Prim::Bool, 1).with_doc("True if something was hit."))
        .field(FieldDesc::new("sensor", 41, Prim::Bool, 1).with_doc("True if the hit collider is a sensor."))
        .field(FieldDesc::new("_pad", 42, Prim::U8, 6));
    desc.owner = OWNER.to_string();
    engine.register_struct(desc).map_err(|e| e.to_string())?;
    Ok(())
}

fn parse_exclude(bits: u64) -> Result<Option<Entity>, i32> {
    if bits == 0 {
        return Ok(None);
    }
    entity_from_bits(bits).map(Some).ok_or(STATUS_BAD_ENTITY)
}

fn filter_for(exclude: Option<Entity>, groups: Option<CollisionGroups3D>, include_sensors: bool) -> QueryFilter3D {
    let mut filter = QueryFilter3D::new().with_sensors(include_sensors);
    if let Some(e) = exclude {
        filter = filter.exclude(e);
    }
    if let Some(g) = groups {
        filter = filter.with_groups(g);
    }
    filter
}

fn check_lent_and_reserve(
    c: &mut efeengine_core::efevm::Caller<'_, efeengine_core::scripting::ScriptHost>,
    scripts: &Physics3DScripts,
    func: &'static str,
) -> Result<Result<(), i32>, efeengine_core::efevm::Trap> {
    let available = scripts.lent_read().is_some();
    if !available {
        let st = run(c, &scripts.shared, |g, w| g.deny(w, func, STATUS_UNAVAILABLE))?;
        return Ok(Err(st));
    }
    let res = run(c, &scripts.shared, |g, w| g.reserve_query(w, func))?;
    Ok(res)
}

/// Registers all read and spatial-query host functions.
pub(crate) fn register(engine: &mut Engine, scripts: &Physics3DScripts) -> Result<(), String> {
    let map_err = |r: Result<(), efeengine_core::efevm::RegistryError>| r.map_err(|e| e.to_string());
    let vec3 = || T::Struct(BUKE_VEC3_STRUCT.to_string());
    let ray_hit = || T::Struct(RAY_HIT_STRUCT.to_string());

    macro_rules! reg {
        ($desc:expr, $f:expr) => {
            map_err(engine.register_host_fn($desc, $f))?
        };
    }

    // velocity(entity) -> Vec3
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "velocity")
            .doc("Read the linear velocity (Vec3, m/s) of `entity`'s rigid body as of the last sync/step. Returns (0, 0, 0) if missing, stale, limited, or unavailable.")
            .param("entity", T::Entity)
            .param(OUT_STRUCT_PARAM, vec3()),
        move |c, a, _| {
            let e = alive_entity(c, a.entity(0)?);
            let out = a.ptr(1)?;
            let mut val = Vec3::ZERO;
            if let Some(ent) = e {
                if let Ok(()) = check_lent_and_reserve(c, &sc, "velocity")?
                    && let Ok(Some(v)) = with_lent_physics(&sc.lent, |p| p.linear_velocity(ent))
                {
                    val = v;
                }
            } else {
                let _ = run(c, &sc.shared, |g, w| g.deny(w, "velocity", STATUS_BAD_ENTITY))?;
            }
            write_buke_vec3(c, out, val)?;
            Ok(HostOk::Continue)
        }
    );

    // angular_velocity(entity) -> Vec3
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "angular_velocity")
            .doc("Read the angular velocity (Vec3, rad/s) of `entity`'s rigid body as of the last sync/step. Returns (0, 0, 0) if missing, stale, limited, or unavailable.")
            .param("entity", T::Entity)
            .param(OUT_STRUCT_PARAM, vec3()),
        move |c, a, _| {
            let e = alive_entity(c, a.entity(0)?);
            let out = a.ptr(1)?;
            let mut val = Vec3::ZERO;
            if let Some(ent) = e {
                if let Ok(()) = check_lent_and_reserve(c, &sc, "angular_velocity")?
                    && let Ok(Some(v)) = with_lent_physics(&sc.lent, |p| p.angular_velocity(ent))
                {
                    val = v;
                }
            } else {
                let _ = run(c, &sc.shared, |g, w| g.deny(w, "angular_velocity", STATUS_BAD_ENTITY))?;
            }
            write_buke_vec3(c, out, val)?;
            Ok(HostOk::Continue)
        }
    );

    // gravity() -> Vec3
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "gravity")
            .doc("Read the current world gravity (Vec3, m/s^2). Returns (0, 0, 0) if limited or unavailable.")
            .param(OUT_STRUCT_PARAM, vec3()),
        move |c, a, _| {
            let out = a.ptr(0)?;
            let mut val = Vec3::ZERO;
            if let Ok(()) = check_lent_and_reserve(c, &sc, "gravity")?
                && let Ok(v) = with_lent_physics(&sc.lent, |p| p.gravity())
            {
                val = v;
            }
            write_buke_vec3(c, out, val)?;
            Ok(HostOk::Continue)
        }
    );

    // is_sleeping(entity) -> bool
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "is_sleeping")
            .doc("True if `entity`'s rigid body is currently sleeping. Returns false if missing, stale, limited, or unavailable.")
            .param("entity", T::Entity)
            .result("sleeping", T::Bool),
        move |c, a, r| {
            let e = alive_entity(c, a.entity(0)?);
            let sleeping = if let Some(ent) = e {
                if let Ok(()) = check_lent_and_reserve(c, &sc, "is_sleeping")? {
                    with_lent_physics(&sc.lent, |p| p.is_sleeping(ent).unwrap_or(false)).unwrap_or(false)
                } else {
                    false
                }
            } else {
                let _ = run(c, &sc.shared, |g, w| g.deny(w, "is_sleeping", STATUS_BAD_ENTITY))?;
                false
            };
            r.set_bool(0, sleeping)?;
            Ok(HostOk::Continue)
        }
    );

    // cast_ray(origin, direction, max_distance, exclude) -> RayHit
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "cast_ray")
            .doc("Cast a ray against solid colliders (sensors excluded). Pass an uninitialized `var none: Entity` to exclude nothing. Returns a RayHit.")
            .param("origin", vec3())
            .param("direction", vec3())
            .param("max_distance", T::F32)
            .param("exclude", T::Entity)
            .param(OUT_STRUCT_PARAM, ray_hit()),
        move |c, a, _| {
            let origin = read_buke_vec3(c, a.ptr(0)?)?;
            let dir = read_buke_vec3(c, a.ptr(1)?)?.and_then(valid_dir);
            let max_dist = a.f32(2)?;
            let exclude = parse_exclude(a.entity(3)?);
            let out = a.ptr(4)?;
            let hit = (|| {
                let (Some(origin), Some(dir)) = (origin, dir) else {
                    return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray", STATUS_BAD_ARG))?));
                };
                if !max_dist.is_finite() || max_dist < 0.0 {
                    return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray", STATUS_BAD_ARG))?));
                }
                let exclude = match exclude {
                    Ok(e) => e,
                    Err(st) => return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray", st))?)),
                };
                if let Err(st) = check_lent_and_reserve(c, &sc, "cast_ray")? {
                    return Ok(RayHitData::miss(st));
                }
                let filter = filter_for(exclude, None, false);
                match with_lent_physics(&sc.lent, |p| p.cast_ray(origin, dir, max_dist, true, &filter)) {
                    Ok(Some(h)) => Ok(RayHitData {
                        entity: entity_to_bits(h.entity),
                        point: h.point,
                        normal: h.normal,
                        distance: h.distance,
                        status: STATUS_OK,
                        hit: true,
                        sensor: h.sensor,
                    }),
                    Ok(None) => Ok(RayHitData::miss(STATUS_OK)),
                    Err(st) => Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray", st))?)),
                }
            })()?;
            c.write_bytes(out, &hit.to_bytes())?;
            Ok(HostOk::Continue)
        }
    );

    // cast_ray_groups(origin, direction, max_distance, exclude, memberships, filter, include_sensors) -> RayHit
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "cast_ray_groups")
            .doc("Like cast_ray, with collision group masks (`0..=4294967295`) and sensor inclusion. Returns a RayHit.")
            .param("origin", vec3())
            .param("direction", vec3())
            .param("max_distance", T::F32)
            .param("exclude", T::Entity)
            .param("memberships", T::I64)
            .param("filter", T::I64)
            .param("include_sensors", T::Bool)
            .param(OUT_STRUCT_PARAM, ray_hit()),
        move |c, a, _| {
            let origin = read_buke_vec3(c, a.ptr(0)?)?;
            let dir = read_buke_vec3(c, a.ptr(1)?)?.and_then(valid_dir);
            let max_dist = a.f32(2)?;
            let exclude = parse_exclude(a.entity(3)?);
            let (m, f) = (valid_group_mask(a.i64(4)?), valid_group_mask(a.i64(5)?));
            let include_sensors = a.bool(6)?;
            let out = a.ptr(7)?;
            let hit = (|| {
                let (Some(origin), Some(dir), Some(m), Some(f)) = (origin, dir, m, f) else {
                    return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray_groups", STATUS_BAD_ARG))?));
                };
                if !max_dist.is_finite() || max_dist < 0.0 {
                    return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray_groups", STATUS_BAD_ARG))?));
                }
                let exclude = match exclude {
                    Ok(e) => e,
                    Err(st) => return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray_groups", st))?)),
                };
                if let Err(st) = check_lent_and_reserve(c, &sc, "cast_ray_groups")? {
                    return Ok(RayHitData::miss(st));
                }
                let filter = filter_for(exclude, Some(CollisionGroups3D::new(m, f)), include_sensors);
                match with_lent_physics(&sc.lent, |p| p.cast_ray(origin, dir, max_dist, true, &filter)) {
                    Ok(Some(h)) => Ok(RayHitData {
                        entity: entity_to_bits(h.entity),
                        point: h.point,
                        normal: h.normal,
                        distance: h.distance,
                        status: STATUS_OK,
                        hit: true,
                        sensor: h.sensor,
                    }),
                    Ok(None) => Ok(RayHitData::miss(STATUS_OK)),
                    Err(st) => Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ray_groups", st))?)),
                }
            })()?;
            c.write_bytes(out, &hit.to_bytes())?;
            Ok(HostOk::Continue)
        }
    );

    // cast_ball(origin, radius, direction, max_distance, exclude) -> RayHit
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "cast_ball")
            .doc("Sweep a sphere of `radius > 0` from `origin` along `direction` up to `max_distance` against solid colliders. Returns a RayHit.")
            .param("origin", vec3())
            .param("radius", T::F32)
            .param("direction", vec3())
            .param("max_distance", T::F32)
            .param("exclude", T::Entity)
            .param(OUT_STRUCT_PARAM, ray_hit()),
        move |c, a, _| {
            let origin = read_buke_vec3(c, a.ptr(0)?)?;
            let radius = a.f32(1)?;
            let dir = read_buke_vec3(c, a.ptr(2)?)?.and_then(valid_dir);
            let max_dist = a.f32(3)?;
            let exclude = parse_exclude(a.entity(4)?);
            let out = a.ptr(5)?;
            let hit = (|| {
                let (Some(origin), Some(dir)) = (origin, dir) else {
                    return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ball", STATUS_BAD_ARG))?));
                };
                if !radius.is_finite() || radius <= 0.0 || !max_dist.is_finite() || max_dist < 0.0 {
                    return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ball", STATUS_BAD_ARG))?));
                }
                let exclude = match exclude {
                    Ok(e) => e,
                    Err(st) => return Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ball", st))?)),
                };
                if let Err(st) = check_lent_and_reserve(c, &sc, "cast_ball")? {
                    return Ok(RayHitData::miss(st));
                }
                let filter = filter_for(exclude, None, false);
                let shape = ColliderShape3D::Ball { radius };
                match with_lent_physics(&sc.lent, |p| p.cast_shape(&shape, origin, Quat::IDENTITY, dir, max_dist, 0.0, true, &filter)) {
                    Ok(Ok(Some(h))) => Ok(RayHitData {
                        entity: entity_to_bits(h.entity),
                        point: h.point,
                        normal: h.normal,
                        distance: h.distance,
                        status: STATUS_OK,
                        hit: true,
                        sensor: h.sensor,
                    }),
                    Ok(Ok(None)) => Ok(RayHitData::miss(STATUS_OK)),
                    Ok(Err(_)) => Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ball", STATUS_BAD_ARG))?)),
                    Err(st) => Ok(RayHitData::miss(run(c, &sc.shared, |g, w| g.deny(w, "cast_ball", st))?)),
                }
            })()?;
            c.write_bytes(out, &hit.to_bytes())?;
            Ok(HostOk::Continue)
        }
    );

    // overlap_ball(center, radius) -> count (or -status)
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "overlap_ball")
            .doc("Find solid colliders overlapping a sphere (sorted by handle bits, capped at 1024). Returns the count (read each with `overlap_entity(i)`) or a negative status code.")
            .param("center", vec3())
            .param("radius", T::F32)
            .result("count", T::I32),
        move |c, a, r| {
            let center = read_buke_vec3(c, a.ptr(0)?)?;
            let radius = a.f32(1)?;
            let count = (|| -> Result<i32, efeengine_core::efevm::Trap> {
                let Some(center) = center else {
                    return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_ball", STATUS_BAD_ARG))?);
                };
                if !radius.is_finite() || radius <= 0.0 {
                    return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_ball", STATUS_BAD_ARG))?);
                }
                if let Err(st) = check_lent_and_reserve(c, &sc, "overlap_ball")? {
                    return Ok(-st);
                }
                let shape = ColliderShape3D::Ball { radius };
                let filter = QueryFilter3D::new();
                let mut entities = match with_lent_physics(&sc.lent, |p| p.intersect_shape(&shape, center, Quat::IDENTITY, &filter)) {
                    Ok(Ok(list)) => list,
                    Ok(Err(_)) => return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_ball", STATUS_BAD_ARG))?),
                    Err(st) => return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_ball", st))?),
                };
                entities.truncate(MAX_OVERLAP_RESULTS);
                let len = entities.len() as i32;
                let w = who(c)?;
                let mut g = sc.lock();
                g.ensure_mod(&w);
                g.overlaps.insert(w.id, entities);
                Ok(len)
            })()?;
            r.set_i32(0, count)?;
            Ok(HostOk::Continue)
        }
    );

    // overlap_box(center, half_extents) -> count (or -status)
    let sc = scripts.clone();
    reg!(
        HostFn::new(NS, "overlap_box")
            .doc("Find solid colliders overlapping an axis-aligned box (sorted by handle bits, capped at 1024). Returns the count (read each with `overlap_entity(i)`) or a negative status code.")
            .param("center", vec3())
            .param("half_extents", vec3())
            .result("count", T::I32),
        move |c, a, r| {
            let center = read_buke_vec3(c, a.ptr(0)?)?;
            let half = read_buke_vec3(c, a.ptr(1)?)?;
            let count = (|| -> Result<i32, efeengine_core::efevm::Trap> {
                let (Some(center), Some(half)) = (center, half) else {
                    return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_box", STATUS_BAD_ARG))?);
                };
                if half.x <= 0.0 || half.y <= 0.0 || half.z <= 0.0 {
                    return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_box", STATUS_BAD_ARG))?);
                }
                if let Err(st) = check_lent_and_reserve(c, &sc, "overlap_box")? {
                    return Ok(-st);
                }
                let shape = ColliderShape3D::Box { half_extents: half };
                let filter = QueryFilter3D::new();
                let mut entities = match with_lent_physics(&sc.lent, |p| p.intersect_shape(&shape, center, Quat::IDENTITY, &filter)) {
                    Ok(Ok(list)) => list,
                    Ok(Err(_)) => return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_box", STATUS_BAD_ARG))?),
                    Err(st) => return Ok(-run(c, &sc.shared, |g, w| g.deny(w, "overlap_box", st))?),
                };
                entities.truncate(MAX_OVERLAP_RESULTS);
                let len = entities.len() as i32;
                let w = who(c)?;
                let mut g = sc.lock();
                g.ensure_mod(&w);
                g.overlaps.insert(w.id, entities);
                Ok(len)
            })()?;
            r.set_i32(0, count)?;
            Ok(HostOk::Continue)
        }
    );

    // overlap_entity(index) -> Entity
    let s = scripts.shared.clone();
    reg!(
        HostFn::new(NS, "overlap_entity")
            .doc("Return entity `index` from the calling module's last overlap_ball or overlap_box call (null handle 0 if out of range).")
            .param("index", T::I32)
            .result("entity", T::Entity),
        move |c, a, r| {
            let idx = a.i32(0)?;
            let bits = if idx < 0 {
                0
            } else {
                let w = who(c)?;
                let mut g = s.lock().unwrap_or_else(|e| e.into_inner());
                g.ensure_mod(&w);
                g.overlaps.get(&w.id).and_then(|list| list.get(idx as usize)).map_or(0, |&e| entity_to_bits(e))
            };
            r.set_entity(0, bits)?;
            Ok(HostOk::Continue)
        }
    );

    Ok(())
}
