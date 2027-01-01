//! Generated 2D platformer map built from `physics2d` colliders through `capture_platformer`,
//! plus fixed-step `CharacterController2D::move_pure` action playback so agents visibly jump,
//! drop, drop through one-way platforms, climb ladders, walk slopes and step up treads.

use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_4;

use efeengine_core::hecs::{Entity, World};
use efeengine_core::math::Vec2;
use efeengine_core::prelude::Transform;
use efeengine_navigation::adapters::physics2d::{Capture2D, capture_platformer};
use efeengine_navigation::adapters::{AdapterLimits, SourceFilter, SourceSelection};
use efeengine_navigation::{
    ActionKind, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, LinkDirection, NavPath, NavPoint,
    PlatformBakeConfig, PlatformLadder, PlatformLimits, PlatformProfile, Quantizer,
};
use efeengine_physics2d::{CharacterController2D, Collider2D, Physics2D, Physics2DConfig, QueryFilter2D, RigidBody2D};

/// Fixed simulation tick used for both baking and playback.
pub const DEMO_DT: f32 = 1.0 / 60.0;
/// Gravity magnitude used in the generated platformer scene.
pub const DEMO_GRAVITY: f32 = 20.0;
/// Ladder ID connecting the lower left floor to the upper goal platform.
pub const DEMO_LADDER_ID: u64 = 77;
/// Stable source ID for the one-way platform (used for drop-through exclusion).
pub const DEMO_ONE_WAY_ID: u64 = 10;

/// Visual rectangle descriptor shared between collision authoring and `view.rs`.
#[derive(Clone, Copy, Debug)]
pub struct DemoBlock {
    pub center: Vec2,
    pub size: Vec2,
    pub rotation: f32,
    pub color: [f32; 4],
    pub one_way: bool,
    pub id: u64,
}

/// Complete generated platformer fixture including physics world for real playback.
pub struct GeneratedPlatformer {
    pub world: World,
    pub physics: Physics2D,
    pub entities: BTreeMap<u64, Entity>,
    pub baked: BakedMap,
    pub profile: PlatformProfile,
    pub ctrl: CharacterController2D,
    pub blocks: Vec<DemoBlock>,
}

/// Construct the canonical `PlatformProfile` matching the demo scene.
pub fn demo_profile() -> PlatformProfile {
    PlatformProfile {
        radius: 0.20,
        height: 1.00,
        max_walk_speed: 4.00,
        max_air_speed: 4.00,
        jump_height: 2.50,
        gravity: DEMO_GRAVITY,
        safe_fall: 4.00,
        max_step: 0.20,
        min_step_width: 0.085,
        max_slope_radians: FRAC_PI_4,
        skin: 0.0056,
        fixed_dt: DEMO_DT,
        allow_drop_through: true,
        ladder_speed: 3.00,
    }
}

/// Build the generated platformer visual blocks for `view.rs` rendering.
pub fn demo_blocks() -> Vec<DemoBlock> {
    vec![
        // Left ground floor (-10..-2.5, top y=-4.0)
        DemoBlock {
            center: Vec2::new(-6.25, -4.4),
            size: Vec2::new(7.5, 0.8),
            rotation: 0.0,
            color: [0.16, 0.21, 0.30, 1.0],
            one_way: false,
            id: 1,
        },
        // Right ground floor (0.0..10.0, top y=-4.0) — 2.5u gap jump from left ground
        DemoBlock {
            center: Vec2::new(5.0, -4.4),
            size: Vec2::new(10.0, 0.8),
            rotation: 0.0,
            color: [0.16, 0.21, 0.30, 1.0],
            one_way: false,
            id: 2,
        },
        // Low thin ceiling over left ground (-8.0..-5.8, y=-2.7)
        DemoBlock {
            center: Vec2::new(-6.9, -2.7),
            size: Vec2::new(2.2, 0.12),
            rotation: 0.0,
            color: [0.45, 0.22, 0.22, 1.0],
            one_way: false,
            id: 3,
        },
        // Reachable high platform (+2.0 above right ground: top y=-2.0)
        DemoBlock {
            center: Vec2::new(1.5, -2.2),
            size: Vec2::new(3.6, 0.4),
            rotation: 0.0,
            color: [0.18, 0.26, 0.36, 1.0],
            one_way: false,
            id: 4,
        },
        // Platform too high (+2.7 above right ground: top y=-1.3) — no direct jump from right ground
        DemoBlock {
            center: Vec2::new(7.25, -1.5),
            size: Vec2::new(3.5, 0.4),
            rotation: 0.0,
            color: [0.36, 0.19, 0.19, 1.0],
            one_way: false,
            id: 5,
        },
        // One-way platform with drop-through (-3.8..-0.2, top y=-2.4)
        DemoBlock {
            center: Vec2::new(-2.0, -2.5),
            size: Vec2::new(3.6, 0.2),
            rotation: 0.0,
            color: [0.32, 0.25, 0.12, 1.0],
            one_way: true,
            id: DEMO_ONE_WAY_ID,
        },
        // Upper goal deck reached by ladder (-9.5..-5.0, top y=-0.9)
        DemoBlock {
            center: Vec2::new(-7.25, -1.0),
            size: Vec2::new(4.5, 0.2),
            rotation: 0.0,
            color: [0.16, 0.30, 0.24, 1.0],
            one_way: true,
            id: 6,
        },
        // Walkable slope segment ramp (x=3.5..6.0, rising -4.0..-3.3)
        DemoBlock {
            center: Vec2::new(4.75, -3.65),
            size: Vec2::new(2.596, 0.14),
            rotation: 0.273,
            color: [0.22, 0.28, 0.38, 1.0],
            one_way: false,
            id: 7,
        },
        // Two step treads (step rise 0.15 <= max_step 0.20)
        DemoBlock {
            center: Vec2::new(7.2, -3.925),
            size: Vec2::new(1.2, 0.15),
            rotation: 0.0,
            color: [0.20, 0.28, 0.36, 1.0],
            one_way: false,
            id: 8,
        },
        DemoBlock {
            center: Vec2::new(8.4, -3.85),
            size: Vec2::new(1.2, 0.30),
            rotation: 0.0,
            color: [0.20, 0.28, 0.36, 1.0],
            one_way: false,
            id: 9,
        },
    ]
}

/// Build the physics2d world, capture exact colliders through `capture_platformer`, and bake.
pub fn build() -> Result<GeneratedPlatformer, Box<dyn std::error::Error>> {
    let mut world = World::new();
    let mut entities = BTreeMap::new();
    let blocks = demo_blocks();

    for b in &blocks {
        let col = Collider2D::cuboid(b.size.x * 0.5, b.size.y * 0.5).with_one_way(b.one_way);
        let ent = world.spawn((Transform { position: b.center, rotation: b.rotation, ..Transform::default() }, RigidBody2D::fixed(), col));
        entities.insert(b.id, ent);
    }

    let mut physics = Physics2D::new(Physics2DConfig { gravity: Vec2::new(0.0, -DEMO_GRAVITY), ..Physics2DConfig::meters() });
    physics.sync(&world);

    let profile = demo_profile();
    let cfg = BakeConfig::platformer(PlatformBakeConfig {
        profile,
        length_unit: 1.0,
        samples_per_interval: 4,
        max_links_per_pair: 2,
        limits: PlatformLimits::default(),
    })
    .with_quantizer(Quantizer::meters());

    let mut id_lookup = BTreeMap::new();
    for (&id, &ent) in &entities {
        id_lookup.insert(ent, id);
    }
    let filter = SourceFilter {
        include_one_way: true,
        select: Some(&|e| {
            let sid = e.and_then(|ent| id_lookup.get(&ent).copied());
            Some(SourceSelection { area: 0, stable_id: sid, required: true })
        }),
        ..SourceFilter::default()
    };

    let gathered = capture_platformer(&world, &physics, Capture2D::new(cfg.quantizer, 0.02), AdapterLimits::default(), filter)?.finish()?;
    let mut input = gathered.into_platformer(None);
    input.ladders.push(PlatformLadder {
        id: DEMO_LADDER_ID,
        bottom: Vec2::new(-5.4, -4.0),
        top: Vec2::new(-5.4, -0.9),
        half_width: 0.25,
        direction: LinkDirection::Both,
        required_capabilities: 0,
    });

    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default())?;
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited())? {
            break map;
        }
    };

    let half_height = ((profile.height - 2.0 * profile.radius) * 0.5).max(0.0);
    let ctrl = CharacterController2D {
        half_height,
        radius: profile.radius,
        max_slope_climb_angle: profile.max_slope_radians,
        min_slope_slide_angle: profile.max_slope_radians,
        step_height: Some(profile.max_step),
        step_min_width: profile.min_step_width,
        step_include_dynamic: false,
        snap_to_ground: None,
        offset: profile.skin,
        up: Vec2::Y,
        slide: true,
        push_dynamic_bodies: false,
        mass: 80.0,
        normal_nudge_factor: 1.0e-4,
    };
    Ok(GeneratedPlatformer { world, physics, entities, baked, profile, ctrl, blocks })
}

/// Fixed-step agent replaying a [`NavPath`] through `CharacterController2D::move_pure`.
pub struct AgentPlayback {
    pub pos: Vec2,
    pub vy: f32,
    pub point_idx: usize,
    pub action_ticks: u32,
    pub active_action: Option<usize>,
    pub done: bool,
}

impl AgentPlayback {
    /// Place the agent standing on `start_foot`.
    pub fn new(start_foot: Vec2, ctrl: &CharacterController2D) -> Self {
        Self {
            pos: Vec2::new(start_foot.x, start_foot.y + ctrl.half_height + ctrl.radius + ctrl.offset),
            vy: 0.0,
            point_idx: 0,
            action_ticks: 0,
            active_action: None,
            done: false,
        }
    }

    /// Current foot world coordinate `(x, y)`.
    pub fn foot(&self, ctrl: &CharacterController2D) -> Vec2 {
        Vec2::new(self.pos.x, self.pos.y - ctrl.half_height - ctrl.radius - ctrl.offset)
    }

    /// Advance one fixed tick (`DEMO_DT`) using the real `move_pure` controller.
    pub fn step(&mut self, sim: &GeneratedPlatformer, path: &NavPath) {
        if self.done || path.points().is_empty() {
            self.done = true;
            return;
        }
        let pts = path.points();
        if self.point_idx >= pts.len() {
            self.done = true;
            return;
        }

        // Execute an active link action (jump, drop, drop-through, ladder, step).
        if let Some(ai) = self.active_action {
            let act = path.actions()[ai];
            let Some(NavPoint::Two(land)) = Some(act.landing) else {
                self.active_action = None;
                return;
            };
            match act.kind {
                ActionKind::Ladder => {
                    let dy = land.y - self.foot(&sim.ctrl).y;
                    let step_y = sim.profile.ladder_speed * DEMO_DT;
                    if dy.abs() <= step_y {
                        self.pos = Vec2::new(land.x, land.y + sim.ctrl.half_height + sim.ctrl.radius + sim.ctrl.offset);
                        self.vy = 0.0;
                        self.active_action = None;
                        self.point_idx = (self.point_idx + 1).min(pts.len());
                    } else {
                        self.pos.y += dy.signum() * step_y;
                        self.pos.x = land.x;
                        self.vy = 0.0;
                    }
                    self.action_ticks += 1;
                    return;
                }
                ActionKind::Jump => {
                    let vel = act.initial_velocity.and_then(|v| v.as_two()).unwrap_or(Vec2::ZERO);
                    if self.action_ticks == 0 {
                        self.vy = vel.y;
                    }
                    self.vy -= DEMO_GRAVITY * DEMO_DT;
                    let res = sim
                        .ctrl
                        .move_pure(&sim.physics, self.pos, Vec2::new(vel.x * DEMO_DT, self.vy * DEMO_DT), DEMO_DT, &QueryFilter2D::new())
                        .expect("move_pure");
                    self.pos = res.position;
                    self.action_ticks += 1;
                    if res.grounded && self.vy <= 0.0 && self.action_ticks > 2 {
                        self.vy = 0.0;
                        self.active_action = None;
                        self.point_idx = (self.point_idx + 1).min(pts.len());
                    }
                    return;
                }
                ActionKind::Drop => {
                    let vel = act.initial_velocity.and_then(|v| v.as_two()).unwrap_or(Vec2::ZERO);
                    self.vy -= DEMO_GRAVITY * DEMO_DT;
                    let res = sim
                        .ctrl
                        .move_pure(&sim.physics, self.pos, Vec2::new(vel.x * DEMO_DT, self.vy * DEMO_DT), DEMO_DT, &QueryFilter2D::new())
                        .expect("move_pure");
                    self.pos = res.position;
                    self.action_ticks += 1;
                    if res.grounded {
                        // Still on the platform or rolling over its corner, or down at the landing height.
                        self.vy = 0.0;
                        if self.foot(&sim.ctrl).y <= land.y + 0.1 {
                            self.active_action = None;
                            self.point_idx = (self.point_idx + 1).min(pts.len());
                        }
                    }
                    return;
                }
                ActionKind::DropThrough => {
                    let filter = match sim.entities.get(&act.support_id) {
                        Some(&ent) => QueryFilter2D::new().exclude(ent),
                        None => QueryFilter2D::new(),
                    };
                    self.vy -= DEMO_GRAVITY * DEMO_DT;
                    let res =
                        sim.ctrl.move_pure(&sim.physics, self.pos, Vec2::new(0.0, self.vy * DEMO_DT), DEMO_DT, &filter).expect("move_pure");
                    self.pos = res.position;
                    self.action_ticks += 1;
                    if res.grounded {
                        self.vy = 0.0;
                        self.active_action = None;
                        self.point_idx = (self.point_idx + 1).min(pts.len());
                    }
                    return;
                }
                _ => {
                    self.active_action = None;
                }
            }
        }

        // Walk toward current target path point with gravity-first movement.
        let pt = pts[self.point_idx];
        let Some(target) = pt.position.as_two() else {
            self.point_idx += 1;
            return;
        };
        let dx = target.x - self.pos.x;
        let max_dx = sim.profile.max_walk_speed * DEMO_DT;
        if dx.abs() <= max_dx + 0.02 {
            if let Some(ai) = pt.action {
                self.active_action = Some(ai as usize);
                self.action_ticks = 0;
            } else {
                self.point_idx += 1;
                if self.point_idx >= pts.len() {
                    self.done = true;
                }
            }
            return;
        }
        let vx = dx.signum() * sim.profile.max_walk_speed;
        self.vy -= DEMO_GRAVITY * DEMO_DT;
        let res = sim
            .ctrl
            .move_pure(&sim.physics, self.pos, Vec2::new(vx * DEMO_DT, self.vy * DEMO_DT), DEMO_DT, &QueryFilter2D::new())
            .expect("move_pure");
        self.pos = res.position;
        if res.grounded && self.vy <= 0.0 {
            self.vy = 0.0;
        }
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn hashes() -> String {
    use efeengine_navigation::{AssetLimits, compute_integrity_hash, encode_navmesh};
    let sim = build().expect("bake platformer_gen");
    let bytes = encode_navmesh(&sim.baked, &AssetLimits::default()).expect("encode platformer_gen");
    let in_hex: String = sim.baked.input_hash.iter().map(|b| format!("{b:02x}")).collect();
    let mesh_hex: String = compute_integrity_hash(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    format!("{in_hex}:{mesh_hex}")
}

#[cfg(target_arch = "wasm32")]
#[efeengine_core::wasm_bindgen::prelude::wasm_bindgen(wasm_bindgen = efeengine_core::wasm_bindgen)]
/// Bake the generated platformer scene and return `"<input_hash>:<mesh_hash>"` for the browser fixture.
pub fn platformer_gen_hash() -> String {
    hashes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use efeengine_navigation::{
        FilterId, MapId, NavExtent, NavFilter, NavSnapshot, PathOutcome, PathQuery, SearchScratch, find_path_blocking,
    };
    use std::sync::Arc;

    #[test]
    fn platformer_gen_hashes_are_stable() {
        let h1 = hashes();
        let h2 = hashes();
        assert_eq!(h1, h2);
        // Native and wasm32 must produce this exact "<input_hash>:<mesh_hash>".
        assert_eq!(
            h1,
            "0dbcc92ac9cdcbe6a31c6815f7343c8b240fd9133fb5bb3aba51375b0c51f2fe:5e26a88b2ba70869e0d3d572ddfa31901f7282a54dbc6b4004fbb13ad36d4f9f"
        );
    }

    #[test]
    fn agent_reaches_top_from_ground_with_real_movement() {
        let sim = build().expect("build platformer_gen");
        let snap = NavSnapshot::new(Arc::new(sim.baked.mesh.clone()));
        let start = Vec2::new(-3.0, -4.0);
        let goal = Vec2::new(-7.5, -0.9);
        let mut path = NavPath::with_capacity(64, 64, 16);
        let q = PathQuery::new(MapId::INVALID, NavPoint::Two(start), NavPoint::Two(goal), FilterId::INVALID, NavExtent::uniform(2.0));
        let _s = find_path_blocking(snap, q, NavFilter::all(), SearchScratch::with_capacity(512, 256).unwrap(), &mut path).expect("path");
        assert_eq!(path.outcome, PathOutcome::Complete, "expected path from ground to top platform");
        assert!(!path.actions().is_empty());

        let mut agent = AgentPlayback::new(start, &sim.ctrl);
        for _ in 0..900 {
            if agent.done {
                break;
            }
            agent.step(&sim, &path);
        }
        let foot = agent.foot(&sim.ctrl);
        assert!((foot.y - goal.y).abs() < 0.35 && (foot.x - goal.x).abs() < 1.2, "agent did not reach top: foot={foot:?} goal={goal:?}");
    }
}
