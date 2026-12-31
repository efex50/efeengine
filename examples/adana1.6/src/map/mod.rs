//! Map geometry, AABB collision with smooth step-up, decorative architecture, point lights,
//! raycasting (with wallbang), and bot navigation graphs.

pub mod assault;
pub mod dust2;

use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, RigidBody3D};

use crate::protocol::{MAP_ASSAULT, MAP_DUST2};

/// Marker component for dynamic pushable/blastable oil barrels.
/// The renderer attaches the `oil_barrel.glb` `MeshHandle` to any `PhysicsBarrel` entity missing one.
#[derive(Debug, Clone, Copy, Default)]
pub struct PhysicsBarrel;

/// Manages static map colliders and dynamic interactive physics props in the ECS world.
#[derive(Default)]
pub struct MapPhysicsWorld {
    loaded_map_id: Option<u8>,
    entities: Vec<Entity>,
}

impl MapPhysicsWorld {
    pub fn ensure_loaded(&mut self, world: &mut World, map: &ActiveMap) {
        if self.loaded_map_id == Some(map.id) {
            return;
        }
        for entity in self.entities.drain(..) {
            let _ = world.despawn(entity);
        }

        for b in &map.boxes {
            let size = b.max - b.min;
            if size.x <= 0.001 || size.y <= 0.001 || size.z <= 0.001 {
                continue;
            }
            let center = (b.min + b.max) * 0.5;
            let half = size * 0.5;
            let ent = world.spawn((
                Transform3D::from_position(center),
                RigidBody3D::fixed(),
                Collider3D::cuboid(half.x, half.y, half.z),
            ));
            self.entities.push(ent);
        }

        let barrels: &[Vec3] = match map.id {
            MAP_ASSAULT => &[
                vec3(13.28, 0.54, 18.38),
                vec3(14.18, 0.54, 18.68),
                vec3(-24.62, 4.2 + 0.54, -5.42),
                vec3(8.68, 0.54, -3.42),
                vec3(-5.82, 0.54, -3.82),
            ],
            _ => &[
                vec3(-19.0, 2.4 + 0.54, 32.6),
                vec3(35.2, 0.54, 2.4),
                vec3(-21.8, 0.54, 15.6),
            ],
        };

        for &pos in barrels {
            let ent = world.spawn((
                PhysicsBarrel,
                Transform3D::from_position(pos),
                PreviousTransform3D::default(),
                RigidBody3D::dynamic().with_damping(0.35, 0.55),
                Collider3D::cylinder(0.54, 0.34)
                    .with_mass(28.0)
                    .with_friction(0.65)
                    .with_restitution(0.25),
            ));
            self.entities.push(ent);
        }

        self.loaded_map_id = Some(map.id);
    }
}

pub const PLAYER_R: f32 = 0.42;
pub const STAND_H: f32 = 1.80;
pub const CROUCH_H: f32 = 1.24;
pub const STAND_EYE_H: f32 = 1.60;
pub const CROUCH_EYE_H: f32 = 1.06;
pub const STEP_H: f32 = 0.48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapMat {
    DustWall,
    DustGround,
    CrateWood,
    DustDoor,
    AssaultMetal,
    AssaultGround,
    VentMetal,
    SiteMarkerA,
    SiteMarkerB,
    DarkConcrete,
    // New architectural & prop materials
    DustTrim,
    AssaultBrick,
    EmissiveLamp,
    WindowDark,
    SteelBeam,
    VehicleBlue,
    TerracottaRoof,
    HazardYellow,
    BarrelRed,
}

#[derive(Debug, Clone, Copy)]
pub struct MapBox {
    pub min: Vec3,
    pub max: Vec3,
    pub mat: MapMat,
    /// True for wooden crates and doors that bullets can wallbang through.
    pub penetrable: bool,
}

impl MapBox {
    pub fn solid(min: Vec3, max: Vec3, mat: MapMat) -> Self {
        Self { min, max, mat, penetrable: false }
    }

    pub fn wallbang(min: Vec3, max: Vec3, mat: MapMat) -> Self {
        Self { min, max, mat, penetrable: true }
    }

    pub fn intersects_aabb(&self, bmin: Vec3, bmax: Vec3) -> bool {
        self.min.x < bmax.x
            && self.max.x > bmin.x
            && self.min.y < bmax.y
            && self.max.y > bmin.y
            && self.min.z < bmax.z
            && self.max.z > bmin.z
    }
}

/// Non-colliding visual detail geometry (cornices, arches, skyline towers, lamps, cables, trim).
#[derive(Debug, Clone, Copy)]
pub struct DecorBox {
    pub min: Vec3,
    pub max: Vec3,
    pub mat: MapMat,
}

impl DecorBox {
    pub fn new(min: Vec3, max: Vec3, mat: MapMat) -> Self {
        Self { min, max, mat }
    }
}

/// Static point light baked into a map (warehouse lamps, tunnel lanterns, street lights).
#[derive(Debug, Clone, Copy)]
pub struct MapLight {
    pub pos: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct AabbZone {
    pub min: Vec3,
    pub max: Vec3,
}

impl AabbZone {
    pub fn contains(&self, p: Vec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaypointZone {
    General,
    SiteA,
    SiteB,
    Mid,
    TSpawn,
    CtSpawn,
}

#[derive(Debug, Clone)]
pub struct Waypoint {
    pub pos: Vec3,
    pub neighbors: Vec<usize>,
    pub zone: WaypointZone,
}

#[derive(Debug, Clone, Copy)]
pub struct RayHit {
    pub dist: f32,
    pub point: Vec3,
    pub normal: Vec3,
    pub box_idx: usize,
    pub penetrable: bool,
}

#[derive(Debug, Clone)]
pub struct ActiveMap {
    pub id: u8,
    pub name: &'static str,
    pub boxes: Vec<MapBox>,
    pub decor: Vec<DecorBox>,
    pub lights: Vec<MapLight>,
    pub t_spawns: Vec<(Vec3, f32)>,
    pub ct_spawns: Vec<(Vec3, f32)>,
    pub dm_spawns: Vec<(Vec3, f32)>,
    pub buy_t: AabbZone,
    pub buy_ct: AabbZone,
    pub site_a: AabbZone,
    pub site_b: AabbZone,
    pub waypoints: Vec<Waypoint>,
    pub sky_top: [f32; 3],
    pub sky_bottom: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog_density: f32,
    pub sun_yaw: f32,
    pub sun_pitch: f32,
    pub sun_color: [f32; 3],
    pub sun_intensity: f32,
    pub ambient: [f32; 3],
}

impl ActiveMap {
    pub fn from_id(id: u8) -> Self {
        match id {
            MAP_ASSAULT => assault::build(),
            _ => dust2::build(),
        }
    }

    pub fn from_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.contains("assault") {
            Self::from_id(MAP_ASSAULT)
        } else {
            Self::from_id(MAP_DUST2)
        }
    }

    pub fn in_buy_zone(&self, team: u8, pos: Vec3) -> bool {
        match team {
            crate::protocol::TEAM_T => self.buy_t.contains(pos),
            crate::protocol::TEAM_CT => self.buy_ct.contains(pos),
            _ => false,
        }
    }

    /// Returns 1 for Site A, 2 for Site B, 0 otherwise.
    pub fn bomb_site_at(&self, pos: Vec3) -> u8 {
        if self.site_a.contains(pos) {
            1
        } else if self.site_b.contains(pos) {
            2
        } else {
            0
        }
    }

    /// Authentic CS 1.6 map callout name for tactical HUD orientation.
    pub fn callout_at(&self, pos: Vec3) -> &'static str {
        if self.id == MAP_ASSAULT {
            if pos.y >= 2.2
                && pos.x >= 2.5
                && pos.x <= 8.5
                && pos.z >= -16.0
                && pos.z <= -9.5
            {
                return "ROOF VENTS";
            }
            if pos.y >= 4.9
                && pos.x >= -14.5
                && pos.x <= 22.5
                && pos.z >= -24.5
                && pos.z <= 4.5
            {
                return "WAREHOUSE ROOF";
            }
            if pos.x <= -20.5 && pos.z >= -20.5 && pos.z <= 29.0 && pos.y >= 1.5 {
                return "BRIDGE";
            }
            if self.site_a.contains(pos) {
                return "BOMBSITE A";
            }
            if pos.y >= 2.0
                && pos.x >= -0.5
                && pos.x <= 21.0
                && pos.z >= -23.5
                && pos.z <= -13.5
            {
                return "UPPER LOFT";
            }
            if self.site_b.contains(pos) {
                return "BOMBSITE B";
            }
            if pos.x >= -8.0 && pos.x <= 4.0 && pos.z >= 1.0 && pos.z <= 7.0 && pos.y < 4.5 {
                return "MAIN GATE";
            }
            if pos.x >= -14.0 && pos.x <= 22.0 && pos.z >= -24.0 && pos.z <= 4.0 && pos.y < 4.5 {
                return "WAREHOUSE FLOOR";
            }
            if pos.z >= 23.5 {
                return "CT SPAWN";
            }
            if pos.x >= -18.0 && pos.x <= 22.0 && pos.z >= 7.0 && pos.z < 23.5 {
                return "APC STREET";
            }
            if self.buy_ct.contains(pos) {
                return "CT SPAWN";
            }
            return "SIDE ALLEY";
        }

        // de_dust2 callouts
        if self.site_a.contains(pos) || (pos.x >= 18.0 && pos.z <= -23.5 && pos.y >= 1.5) {
            return "BOMBSITE A";
        }
        if pos.x >= 5.0 && pos.x <= 18.5 && pos.z >= -30.0 && pos.z <= -23.5 && pos.y >= 2.0 {
            return "A SHORT";
        }
        if pos.x >= 0.5 && pos.x <= 7.0 && pos.z >= -24.0 && pos.z <= -1.5 && pos.y >= 1.0 {
            return "CATWALK";
        }
        if pos.x >= 27.5 && pos.z >= 7.0 && pos.z <= 16.5 && pos.y < 0.2 {
            return "PIT";
        }
        if pos.x >= 16.0 && pos.x <= 24.8 && pos.z >= 3.8 && pos.z <= 15.4 {
            return "LONG DOORS";
        }
        if pos.x >= 24.0 && pos.z >= -24.0 && pos.z < 16.0 {
            return "A LONG";
        }
        if pos.z >= 29.0 && pos.x >= -24.0 && pos.x <= 22.0 {
            return "T SPAWN";
        }
        if pos.z >= 16.5 && pos.z < 30.0 && pos.x >= -6.5 && pos.x <= -0.5 {
            return "SUICIDE";
        }
        if pos.x >= 9.0 && pos.z >= 15.0 && pos.z < 30.0 {
            return "OUTSIDE LONG";
        }
        if self.site_b.contains(pos) || (pos.x <= -19.5 && pos.z <= -12.5) {
            return "BOMBSITE B";
        }
        if pos.x >= -22.0 && pos.x <= -9.0 && pos.z >= -9.5 && pos.z <= -2.0 {
            return "LOWER TUNNELS";
        }
        if pos.x <= -21.5 && pos.z >= -12.5 && pos.z <= 6.5 {
            return "UPPER TUNNELS";
        }
        if pos.x <= -18.0 && pos.z > 6.5 && pos.z < 31.0 {
            return "OUTSIDE B";
        }
        if pos.x >= 1.0 && pos.x <= 19.5 && pos.z >= -38.0 && pos.z <= -20.5 && pos.y < 2.0 {
            return "CT SPAWN";
        }
        if pos.x >= -20.0 && pos.x <= 2.0 && pos.z >= -32.0 && pos.z <= -15.5 {
            return "CT MID";
        }
        if pos.x >= -10.5 && pos.x <= 1.5 && pos.z >= -16.5 && pos.z <= -11.5 {
            return "MID DOORS";
        }
        if pos.x >= -10.0 && pos.x <= 2.0 && pos.z >= -11.5 && pos.z <= 2.0 {
            return "LOWER MID";
        }
        if pos.x >= -10.0 && pos.x <= 7.0 && pos.z > 2.0 && pos.z < 18.0 {
            return "TOP MID";
        }
        if pos.z >= 26.0 {
            "T SPAWN"
        } else if pos.x >= 20.0 {
            "A LONG"
        } else if pos.x <= -20.0 {
            "UPPER TUNNELS"
        } else if pos.z <= -15.0 {
            "CT MID"
        } else {
            "TOP MID"
        }
    }

    pub fn overlaps_player(&self, pos: Vec3, radius: f32, height: f32) -> bool {
        let bmin = vec3(pos.x - radius, pos.y + 0.01, pos.z - radius);
        let bmax = vec3(pos.x + radius, pos.y + height - 0.01, pos.z + radius);
        self.boxes.iter().any(|b| b.intersects_aabb(bmin, bmax))
    }

    pub fn can_stand(&self, pos: Vec3, radius: f32, stand_h: f32) -> bool {
        !self.overlaps_player(pos, radius, stand_h)
    }

    /// Swept axis-separated AABB movement with smooth stair step-up and ground detection.
    pub fn move_player(&self, mut pos: Vec3, mut vel: Vec3, dt: f32, height: f32) -> (Vec3, Vec3, bool) {
        let r = PLAYER_R;
        let dx = vel.x * dt;
        if dx.abs() > 1e-6 {
            let try_x = vec3(pos.x + dx, pos.y, pos.z);
            if !self.overlaps_player(try_x, r, height) {
                pos.x = try_x.x;
            } else if let Some(stepped_y) = self.try_step_up(try_x, r, height) {
                pos.x = try_x.x;
                pos.y = stepped_y;
            } else {
                vel.x = 0.0;
            }
        }

        let dz = vel.z * dt;
        if dz.abs() > 1e-6 {
            let try_z = vec3(pos.x, pos.y, pos.z + dz);
            if !self.overlaps_player(try_z, r, height) {
                pos.z = try_z.z;
            } else if let Some(stepped_y) = self.try_step_up(try_z, r, height) {
                pos.z = try_z.z;
                pos.y = stepped_y;
            } else {
                vel.z = 0.0;
            }
        }

        let dy = vel.y * dt;
        let mut grounded = false;
        let target_y = pos.y + dy;
        let bmin = vec3(pos.x - r, target_y.min(pos.y), pos.z - r);
        let bmax = vec3(pos.x + r, target_y.max(pos.y) + height, pos.z + r);

        if dy <= 0.0 {
            let mut best_floor = f32::NEG_INFINITY;
            for b in &self.boxes {
                if b.min.x < bmax.x
                    && b.max.x > bmin.x
                    && b.min.z < bmax.z
                    && b.max.z > bmin.z
                    && b.max.y <= pos.y + 0.08
                    && b.max.y >= target_y - 0.02
                {
                    best_floor = best_floor.max(b.max.y);
                }
            }
            if best_floor > f32::NEG_INFINITY {
                pos.y = best_floor;
                vel.y = 0.0;
                grounded = true;
            } else {
                pos.y = target_y;
                let probe_min = vec3(pos.x - r, pos.y - 0.05, pos.z - r);
                let probe_max = vec3(pos.x + r, pos.y + 0.02, pos.z + r);
                for b in &self.boxes {
                    if b.intersects_aabb(probe_min, probe_max) && b.max.y <= pos.y + 0.05 {
                        pos.y = b.max.y;
                        vel.y = 0.0;
                        grounded = true;
                        break;
                    }
                }
            }
        } else {
            let mut best_ceil = f32::INFINITY;
            for b in &self.boxes {
                if b.min.x < bmax.x
                    && b.max.x > bmin.x
                    && b.min.z < bmax.z
                    && b.max.z > bmin.z
                    && b.min.y >= pos.y + height - 0.08
                    && b.min.y <= target_y + height
                {
                    best_ceil = best_ceil.min(b.min.y - height);
                }
            }
            if best_ceil < f32::INFINITY {
                pos.y = best_ceil;
                vel.y = 0.0;
            } else {
                pos.y = target_y;
            }
        }

        if pos.y < -15.0 {
            pos.y = 1.0;
            vel.y = 0.0;
        }

        (pos, vel, grounded)
    }

    fn try_step_up(&self, target_xz: Vec3, r: f32, height: f32) -> Option<f32> {
        let mut needed_y = target_xz.y;
        let bmin = vec3(target_xz.x - r, target_xz.y + 0.01, target_xz.z - r);
        let bmax = vec3(target_xz.x + r, target_xz.y + STEP_H + 0.02, target_xz.z + r);
        for b in &self.boxes {
            if b.intersects_aabb(bmin, bmax) {
                if b.max.y - target_xz.y <= STEP_H {
                    needed_y = needed_y.max(b.max.y);
                } else {
                    return None;
                }
            }
        }
        if needed_y > target_xz.y {
            let candidate = vec3(target_xz.x, needed_y, target_xz.z);
            if !self.overlaps_player(candidate, r, height) {
                return Some(needed_y);
            }
        }
        None
    }

    /// Move a bouncing grenade sphere (radius 0.12m).
    pub fn move_grenade(&self, mut pos: Vec3, mut vel: Vec3, dt: f32) -> (Vec3, Vec3, bool) {
        let r = 0.12;
        vel.y -= 18.0 * dt;
        let mut bounced = false;

        let nx = vec3(pos.x + vel.x * dt, pos.y, pos.z);
        if self.overlaps_sphere_box(nx, r) {
            vel.x = -vel.x * 0.52;
            vel.z *= 0.85;
            bounced = true;
        } else {
            pos.x = nx.x;
        }

        let nz = vec3(pos.x, pos.y, pos.z + vel.z * dt);
        if self.overlaps_sphere_box(nz, r) {
            vel.z = -vel.z * 0.52;
            vel.x *= 0.85;
            bounced = true;
        } else {
            pos.z = nz.z;
        }

        let ny = vec3(pos.x, pos.y + vel.y * dt, pos.z);
        if self.overlaps_sphere_box(ny, r) {
            if vel.y < 0.0 {
                vel.y = -vel.y * 0.38;
                vel.x *= 0.72;
                vel.z *= 0.72;
                if vel.y.abs() < 0.7 {
                    vel.y = 0.0;
                    vel.x *= 0.6;
                    vel.z *= 0.6;
                }
            } else {
                vel.y = -vel.y * 0.45;
            }
            bounced = true;
        } else {
            pos.y = ny.y;
        }

        (pos, vel, bounced)
    }

    fn overlaps_sphere_box(&self, p: Vec3, r: f32) -> bool {
        let bmin = p - Vec3::splat(r);
        let bmax = p + Vec3::splat(r);
        self.boxes.iter().any(|b| b.intersects_aabb(bmin, bmax))
    }

    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RayHit> {
        let inv = vec3(
            if dir.x.abs() > 1e-8 { 1.0 / dir.x } else { 1e12 },
            if dir.y.abs() > 1e-8 { 1.0 / dir.y } else { 1e12 },
            if dir.z.abs() > 1e-8 { 1.0 / dir.z } else { 1e12 },
        );
        let mut best: Option<RayHit> = None;
        let mut best_t = max_dist;

        for (idx, b) in self.boxes.iter().enumerate() {
            if let Some((t, normal)) = ray_aabb(origin, inv, b.min, b.max, best_t) {
                best_t = t;
                best = Some(RayHit {
                    dist: t,
                    point: origin + dir * t,
                    normal,
                    box_idx: idx,
                    penetrable: b.penetrable,
                });
            }
        }
        best
    }

    pub fn line_of_sight(&self, a: Vec3, b: Vec3) -> bool {
        let delta = b - a;
        let dist = delta.length();
        if dist < 0.01 {
            return true;
        }
        let dir = delta / dist;
        self.raycast(a, dir, dist - 0.05).is_none()
    }

    pub fn nearest_waypoint(&self, pos: Vec3) -> usize {
        self.waypoints
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let da = (a.pos - pos).length_squared();
                let db = (b.pos - pos).length_squared();
                da.total_cmp(&db)
            })
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
}

pub fn ray_aabb(origin: Vec3, inv_dir: Vec3, bmin: Vec3, bmax: Vec3, max_t: f32) -> Option<(f32, Vec3)> {
    let t1 = (bmin.x - origin.x) * inv_dir.x;
    let t2 = (bmax.x - origin.x) * inv_dir.x;
    let t3 = (bmin.y - origin.y) * inv_dir.y;
    let t4 = (bmax.y - origin.y) * inv_dir.y;
    let t5 = (bmin.z - origin.z) * inv_dir.z;
    let t6 = (bmax.z - origin.z) * inv_dir.z;

    let tmin_x = t1.min(t2);
    let tmax_x = t1.max(t2);
    let tmin_y = t3.min(t4);
    let tmax_y = t3.max(t4);
    let tmin_z = t5.min(t6);
    let tmax_z = t5.max(t6);

    let tmin = tmin_x.max(tmin_y).max(tmin_z);
    let tmax = tmax_x.min(tmax_y).min(tmax_z);

    if tmax < 0.0 || tmin > tmax || tmin > max_t || tmin < 0.001 {
        return None;
    }

    let normal = if tmin == tmin_x {
        vec3(if inv_dir.x < 0.0 { 1.0 } else { -1.0 }, 0.0, 0.0)
    } else if tmin == tmin_y {
        vec3(0.0, if inv_dir.y < 0.0 { 1.0 } else { -1.0 }, 0.0)
    } else {
        vec3(0.0, 0.0, if inv_dir.z < 0.0 { 1.0 } else { -1.0 })
    };
    Some((tmin, normal))
}

pub fn add_ramp_z(
    boxes: &mut Vec<MapBox>,
    x0: f32,
    x1: f32,
    z_start: f32,
    z_end: f32,
    y_start: f32,
    y_end: f32,
    mat: MapMat,
) {
    let rise = (y_end - y_start).abs();
    let steps = ((rise / 0.25).ceil() as usize).max(2);
    let base_y = y_start.min(y_end) - 0.5;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let za = z_start + (z_end - z_start) * t0;
        let zb = z_start + (z_end - z_start) * t1;
        let top = y_start + (y_end - y_start) * t1;
        boxes.push(MapBox::solid(
            vec3(x0.min(x1), base_y, za.min(zb)),
            vec3(x0.max(x1), top, za.max(zb)),
            mat,
        ));
    }
}

pub fn add_ramp_x(
    boxes: &mut Vec<MapBox>,
    x_start: f32,
    x_end: f32,
    z0: f32,
    z1: f32,
    y_start: f32,
    y_end: f32,
    mat: MapMat,
) {
    let rise = (y_end - y_start).abs();
    let steps = ((rise / 0.25).ceil() as usize).max(2);
    let base_y = y_start.min(y_end) - 0.5;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let xa = x_start + (x_end - x_start) * t0;
        let xb = x_start + (x_end - x_start) * t1;
        let top = y_start + (y_end - y_start) * t1;
        boxes.push(MapBox::solid(
            vec3(xa.min(xb), base_y, z0.min(z1)),
            vec3(xa.max(xb), top, z0.max(z1)),
            mat,
        ));
    }
}

/// Decorative stepped stone archway frame around a doorway along Z (wall faces +/-Z).
pub fn add_arch_z(decor: &mut Vec<DecorBox>, x0: f32, x1: f32, z: f32, top_y: f32, mat: MapMat) {
    let thick = 0.95;
    // Left & right pilasters
    decor.push(DecorBox::new(vec3(x0 - 0.55, 0.0, z - thick), vec3(x0 + 0.15, top_y + 0.4, z + thick), mat));
    decor.push(DecorBox::new(vec3(x1 - 0.15, 0.0, z - thick), vec3(x1 + 0.55, top_y + 0.4, z + thick), mat));
    // Stepped arch keystone lintel
    decor.push(DecorBox::new(vec3(x0 - 0.65, top_y, z - thick - 0.12), vec3(x1 + 0.65, top_y + 0.55, z + thick + 0.12), mat));
    let mid_x = (x0 + x1) * 0.5;
    decor.push(DecorBox::new(vec3(mid_x - 0.5, top_y - 0.15, z - thick - 0.18), vec3(mid_x + 0.5, top_y + 0.72, z + thick + 0.18), mat));
}

/// Decorative recessed dark window with stone sill & header on a Z-facing wall.
pub fn add_window_z(decor: &mut Vec<DecorBox>, cx: f32, y: f32, z: f32, w: f32, h: f32, trim: MapMat) {
    let hw = w * 0.5;
    decor.push(DecorBox::new(vec3(cx - hw, y, z - 0.16), vec3(cx + hw, y + h, z + 0.16), MapMat::WindowDark));
    // Projecting stone sill & lintel
    decor.push(DecorBox::new(vec3(cx - hw - 0.2, y - 0.18, z - 0.30), vec3(cx + hw + 0.2, y + 0.05, z + 0.30), trim));
    decor.push(DecorBox::new(vec3(cx - hw - 0.2, y + h - 0.05, z - 0.26), vec3(cx + hw + 0.2, y + h + 0.22, z + 0.26), trim));
}

/// Decorative recessed dark window on an X-facing wall.
pub fn add_window_x(decor: &mut Vec<DecorBox>, x: f32, y: f32, cz: f32, w: f32, h: f32, trim: MapMat) {
    let hw = w * 0.5;
    decor.push(DecorBox::new(vec3(x - 0.16, y, cz - hw), vec3(x + 0.16, y + h, cz + hw), MapMat::WindowDark));
    decor.push(DecorBox::new(vec3(x - 0.30, y - 0.18, cz - hw - 0.2), vec3(x + 0.30, y + 0.05, cz + hw + 0.2), trim));
    decor.push(DecorBox::new(vec3(x - 0.26, y + h - 0.05, cz - hw - 0.2), vec3(x + 0.26, y + h + 0.22, cz + hw + 0.2), trim));
}

/// Decorative hanging industrial lamp + matching point light.
pub fn add_hanging_lamp(
    decor: &mut Vec<DecorBox>,
    lights: &mut Vec<MapLight>,
    pos: Vec3,
    ceil_y: f32,
    color: [f32; 3],
    intensity: f32,
    range: f32,
) {
    // Cord
    decor.push(DecorBox::new(vec3(pos.x - 0.04, pos.y + 0.18, pos.z - 0.04), vec3(pos.x + 0.04, ceil_y, pos.z + 0.04), MapMat::SteelBeam));
    // Shade
    decor.push(DecorBox::new(vec3(pos.x - 0.38, pos.y + 0.08, pos.z - 0.38), vec3(pos.x + 0.38, pos.y + 0.22, pos.z + 0.38), MapMat::SteelBeam));
    // Glowing bulb
    decor.push(DecorBox::new(vec3(pos.x - 0.22, pos.y - 0.05, pos.z - 0.22), vec3(pos.x + 0.22, pos.y + 0.08, pos.z + 0.22), MapMat::EmissiveLamp));
    lights.push(MapLight { pos: pos - vec3(0.0, 0.25, 0.0), color, intensity, range });
}

/// Decorative stepped sandstone dome (classic de_dust2 skyline landmark!).
pub fn add_dome(decor: &mut Vec<DecorBox>, cx: f32, base_y: f32, cz: f32, radius: f32, mat: MapMat) {
    let tiers = [
        (1.00, 0.0, 0.7),
        (0.84, 0.7, 1.4),
        (0.62, 1.4, 2.0),
        (0.36, 2.0, 2.5),
        (0.08, 2.5, 3.6), // spire finial
    ];
    for (s, y0, y1) in tiers {
        let r = radius * s;
        decor.push(DecorBox::new(vec3(cx - r, base_y + y0, cz - r), vec3(cx + r, base_y + y1, cz + r), mat));
    }
}

pub fn link_waypoints(wps: &mut [Waypoint], edges: &[(usize, usize)]) {
    for &(a, b) in edges {
        if a < wps.len() && b < wps.len() {
            if !wps[a].neighbors.contains(&b) {
                wps[a].neighbors.push(b);
            }
            if !wps[b].neighbors.contains(&a) {
                wps[b].neighbors.push(a);
            }
        }
    }
}
