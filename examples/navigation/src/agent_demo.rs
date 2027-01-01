//! Live ECS navigation agent demonstration on the generated platformer map (`?mode=platformer-agent`).
//!
//! Uses `NavigationPlugin::with_agents()`, moves the character exclusively with the real
//! `CharacterController2D::move_pure` driven by `NavSteering` and `NavActionStarted`/`NavActionFinished`,
//! and records the active action name so `hud.rs` draws it above the agent as an animation stand-in.

use efeengine_core::math::{Vec2, vec2};
use efeengine_core::prelude::*;
use efeengine_core::render::DebugDraw2D;
use efeengine_navigation::{
    ActionKind, FollowerState, MapId, NavActionFinished, NavActionStarted, NavAgent, NavAgents, NavArrived, NavGoal, NavPoint, NavPosition,
    NavSteering, Navigation, Obstacle, ObstacleEffect, ObstacleId, ObstacleShape, PathAction,
};
use efeengine_physics2d::QueryFilter2D;

use crate::maps::DemoScene;
use crate::platformer_gen::{DEMO_DT, DEMO_GRAVITY, GeneratedPlatformer, build};
use crate::state::DemoState;

/// Droppable carve crate center and half-extents for `TopDown2DColliders`.
pub const COLLIDERS_OBSTACLE_CENTER: Vec2 = vec2(0.0, -0.5);
pub const COLLIDERS_OBSTACLE_HALF: Vec2 = vec2(0.9, 0.9);

/// Center and half-extents of the droppable box obstacle in `TopDown2DRoom` (blocks north lane).
pub const TOPDOWN_OBSTACLE_CENTER: Vec2 = vec2(0.0, 6.0);
pub const TOPDOWN_OBSTACLE_HALF: Vec2 = vec2(1.0, 1.5);
/// Center and half-extents of the droppable box obstacle in `Platform2DAgent` (blocks right floor gap/ramp).
pub const PLATFORMER_OBSTACLE_CENTER: Vec2 = vec2(-2.0, -3.5);
pub const PLATFORMER_OBSTACLE_HALF: Vec2 = vec2(0.4, 0.45);
/// Authored door link ID in `TopDown2DRoom`.
pub const TOPDOWN_DOOR_LINK_ID: u64 = 10;

/// Resource holding the live ECS agent driving the `Platform2DAgent` demo scene.
pub struct EcsPlatformerDemo {
    pub sim: GeneratedPlatformer,
    pub entity: Entity,
    pub pos: Vec2,
    pub vy: f32,
    pub grounded: bool,
    pub preset: usize,
    pub wait_ticks: u32,
    pub active_action: Option<(u64, PathAction, bool)>,
    pub action_label: Option<&'static str>,
    pub screen_pos: Option<Vec2>,
    pub obstacle: Option<ObstacleId>,
    pub map: MapId,
}

pub fn action_name(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Step => "Step",
        ActionKind::Jump => "Jump",
        ActionKind::Drop => "Drop",
        ActionKind::DropThrough => "DropThrough",
        ActionKind::Ladder => "Ladder",
        ActionKind::Door => "Door",
        ActionKind::Lift => "Lift",
        ActionKind::Teleport => "Teleport",
        ActionKind::Custom => "Custom",
    }
}

impl EcsPlatformerDemo {
    pub fn install(engine: &mut Engine, map: MapId) {
        let Ok(sim) = build() else {
            return;
        };
        let presets = DemoScene::Platform2DAgent.presets();
        let (start, goal) = presets[0];
        let start_feet = start.as_two().unwrap_or(vec2(-3.0, -4.0));
        let lift_y = sim.ctrl.radius + sim.ctrl.offset + sim.ctrl.half_height;
        let entity = engine.world_mut().spawn((
            NavAgent {
                arrival_radius: 0.35,
                replan_cooldown_ticks: 10,
                off_corridor_distance: 4.0,
                landing_radius: 0.6,
                auto_finish: true,
                ..NavAgent::new(100, map)
            },
            NavPosition { feet: start, grounded: true },
            NavGoal { position: goal, allow_partial: false },
        ));
        engine.insert_resource(Self {
            pos: vec2(start_feet.x, start_feet.y + lift_y),
            vy: 0.0,
            grounded: true,
            preset: 0,
            wait_ticks: 0,
            active_action: None,
            action_label: None,
            screen_pos: None,
            obstacle: None,
            map,
            sim,
            entity,
        });
        engine.add_system(Stage::FixedUpdate, step_ecs_platformer_agent).order(order::USER).name("nav_demo_ecs_agent");
    }

    pub fn load_preset(&mut self, world: &mut World, idx: usize) {
        let presets = DemoScene::Platform2DAgent.presets();
        self.preset = idx % presets.len();
        let (start, goal) = presets[self.preset];
        let start_feet = start.as_two().unwrap_or(vec2(-3.0, -4.0));
        let lift_y = self.sim.ctrl.radius + self.sim.ctrl.offset + self.sim.ctrl.half_height;
        self.pos = vec2(start_feet.x, start_feet.y + lift_y);
        self.vy = 0.0;
        self.grounded = true;
        self.wait_ticks = 0;
        self.active_action = None;
        self.action_label = None;
        if let Ok(mut np) = world.get::<&mut NavPosition>(self.entity) {
            np.feet = start;
            np.grounded = true;
        }
        if let Ok(mut ng) = world.get::<&mut NavGoal>(self.entity) {
            ng.position = goal;
        }
    }

    pub fn head_world_pos(&self) -> Vec2 {
        self.pos + vec2(0.0, self.sim.ctrl.half_height + self.sim.ctrl.radius + 0.55)
    }

    pub fn draw_overlay(&self, dd: &mut DebugDraw2D) {
        let rad = (self.sim.ctrl.radius + self.sim.ctrl.half_height) * 0.9;
        let c = self.pos;
        let n = c + vec2(0.0, rad);
        let e = c + vec2(rad, 0.0);
        let s = c + vec2(0.0, -rad);
        let w = c + vec2(-rad, 0.0);
        let color = if self.action_label.is_some() { [1.0, 0.55, 0.15, 1.0] } else { [0.35, 0.95, 1.0, 1.0] };
        dd.line(n, e, color).line(e, s, color).line(s, w, color).line(w, n, color);
        if self.obstacle.is_some() {
            draw_box_2d(dd, PLATFORMER_OBSTACLE_CENTER, PLATFORMER_OBSTACLE_HALF, [1.0, 0.25, 0.2, 1.0]);
        }
    }
}

pub fn draw_box_2d(dd: &mut DebugDraw2D, center: Vec2, half: Vec2, color: [f32; 4]) {
    let a = center + vec2(-half.x, -half.y);
    let b = center + vec2(half.x, -half.y);
    let c = center + vec2(half.x, half.y);
    let d = center + vec2(-half.x, half.y);
    dd.line(a, b, color).line(b, c, color).line(c, d, color).line(d, a, color);
    dd.line(a, c, color).line(b, d, color);
}

fn step_ecs_platformer_agent(cx: &mut Ctx<'_>) {
    let active_scene = cx.resources.get::<DemoState>().is_some_and(|s| s.scene == DemoScene::Platform2DAgent);
    if !active_scene {
        return;
    }
    let Some(mut demo) = cx.resources.remove::<EcsPlatformerDemo>() else {
        return;
    };
    let entity = demo.entity;
    let started: Vec<_> = cx.events::<NavActionStarted>().iter().filter(|ev| ev.entity == entity).copied().collect();
    let finished: Vec<_> = cx.events::<NavActionFinished>().iter().filter(|ev| ev.entity == entity).copied().collect();
    let arrived_ev = cx.events::<NavArrived>().iter().any(|ev| ev.entity == entity);

    for st in started {
        demo.active_action = Some((st.serial, st.action, false));
        demo.action_label = Some(action_name(st.action.kind));
    }
    for fin in finished {
        if demo.active_action.is_some_and(|(s, _, _)| s == fin.serial) {
            demo.active_action = None;
            demo.action_label = None;
        }
    }

    let is_arrived = arrived_ev || cx.resources.get::<NavAgents>().is_some_and(|a| a.state(entity) == Some(FollowerState::Arrived));
    if is_arrived {
        demo.wait_ticks = demo.wait_ticks.saturating_add(1);
        if demo.wait_ticks >= 45 {
            let next = demo.preset + 1;
            demo.load_preset(cx.world, next);
        }
        cx.resources.insert(demo);
        return;
    }

    let lift_y = demo.sim.ctrl.radius + demo.sim.ctrl.offset + demo.sim.ctrl.half_height;
    let mut filter = QueryFilter2D::new();
    let (vx, custom_vy) = if let Some((serial, act, launched)) = demo.active_action.as_mut() {
        match act.kind {
            ActionKind::Ladder => {
                let land = act.landing.as_two().unwrap_or(demo.pos);
                let target_pos = vec2(land.x, land.y + lift_y);
                let diff = target_pos - demo.pos;
                let step = demo.sim.profile.ladder_speed * DEMO_DT;
                demo.pos = if diff.length() <= step { target_pos } else { demo.pos + diff.normalize() * step };
                demo.vy = 0.0;
                // Let go at the very top: a little below it the character falls through a one-way platform.
                demo.grounded = demo.pos == target_pos;
                let feet = vec2(demo.pos.x, demo.pos.y - lift_y);
                if let Ok(mut np) = cx.world.get::<&mut NavPosition>(entity) {
                    np.feet = NavPoint::Two(feet);
                    np.grounded = demo.grounded;
                }
                cx.resources.insert(demo);
                return;
            }
            ActionKind::Jump => {
                let vel = act.initial_velocity.and_then(|v| v.as_two()).unwrap_or(Vec2::ZERO);
                if !*launched {
                    // The flight was checked only for starts inside the interval.
                    let (min, max) = act.takeoff_interval.unwrap_or((act.takeoff, act.takeoff));
                    if let (Some(min), Some(max)) = (min.as_two(), max.as_two()) {
                        demo.pos.x = demo.pos.x.clamp(min.x, max.x);
                    }
                    demo.vy = vel.y;
                    *launched = true;
                }
                (vel.x, None)
            }
            ActionKind::Drop => {
                let vel = act.initial_velocity.and_then(|v| v.as_two()).unwrap_or(Vec2::ZERO);
                (vel.x, None)
            }
            ActionKind::DropThrough => {
                if let Some(&e) = demo.sim.entities.get(&act.support_id) {
                    filter = filter.exclude(e);
                }
                (0.0, None)
            }
            ActionKind::Step => {
                let land = act.landing.as_two().unwrap_or(demo.pos);
                let dx = land.x - demo.pos.x;
                ((dx / DEMO_DT).clamp(-demo.sim.profile.max_walk_speed, demo.sim.profile.max_walk_speed), None)
            }
            _ => {
                if let Some(ag) = cx.resources.get_mut::<NavAgents>() {
                    let _ = ag.finish_action(entity, *serial);
                }
                (0.0, Some(0.0))
            }
        }
    } else {
        let dir = cx.world.get::<&NavSteering>(entity).ok().and_then(|s| s.direction.as_two()).unwrap_or(Vec2::ZERO);
        let vx = if dir.x.abs() > 0.01 { dir.x.signum() * demo.sim.profile.max_walk_speed } else { 0.0 };
        (vx, None)
    };

    if let Some(vy_set) = custom_vy {
        demo.vy = vy_set;
    } else {
        demo.vy -= DEMO_GRAVITY * DEMO_DT;
    }
    if let Ok(res) = demo.sim.ctrl.move_pure(&demo.sim.physics, demo.pos, vec2(vx * DEMO_DT, demo.vy * DEMO_DT), DEMO_DT, &filter) {
        demo.pos = res.position;
        demo.grounded = res.grounded && demo.vy <= 0.0;
        if demo.grounded || (demo.vy > 0.0 && res.collisions.iter().any(|c| c.normal.y < -0.5)) {
            demo.vy = 0.0;
        }
    }
    let feet = vec2(demo.pos.x, demo.pos.y - lift_y);
    if let Ok(mut np) = cx.world.get::<&mut NavPosition>(entity) {
        np.feet = NavPoint::Two(feet);
        np.grounded = demo.grounded;
    }
    cx.resources.insert(demo);
}

/// Toggle the droppable box obstacle on the active scene (`O` key).
pub fn toggle_demo_obstacle(cx: &mut Ctx<'_>) {
    let Some(scene) = cx.resources.get::<DemoState>().map(|s| s.scene) else { return };
    if scene == DemoScene::Platform2DAgent {
        let Some(mut demo) = cx.resources.remove::<EcsPlatformerDemo>() else { return };
        if let Some(nav) = cx.resources.get_mut::<Navigation>() {
            if let Some(old) = demo.obstacle.take() {
                let _ = nav.remove_obstacle(old);
            } else {
                let obs = Obstacle {
                    shape: ObstacleShape::Box2 { center: PLATFORMER_OBSTACLE_CENTER, half: PLATFORMER_OBSTACLE_HALF, angle: 0.0 },
                    clearance: 0.0,
                    effect: ObstacleEffect::Block,
                    owner: 1,
                    carve: false,
                };
                if let Ok(id) = nav.add_obstacle(demo.map, obs) {
                    demo.obstacle = Some(id);
                }
            }
        }
        cx.resources.insert(demo);
        return;
    }
    let Some(mut state) = cx.resources.remove::<DemoState>() else { return };
    if let Some(nav) = cx.resources.get_mut::<Navigation>() {
        if let Some(old) = state.demo_obstacle.take() {
            let _ = nav.remove_obstacle(old);
        } else if scene == DemoScene::TopDown2DRoom {
            let obs = Obstacle {
                shape: ObstacleShape::Box2 { center: TOPDOWN_OBSTACLE_CENTER, half: TOPDOWN_OBSTACLE_HALF, angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: false,
            };
            if let Ok(id) = nav.add_obstacle(state.active_map(), obs) {
                state.demo_obstacle = Some(id);
            }
        } else if scene == DemoScene::TopDown2DColliders {
            let obs = Obstacle {
                shape: ObstacleShape::Box2 { center: COLLIDERS_OBSTACLE_CENTER, half: COLLIDERS_OBSTACLE_HALF, angle: 0.0 },
                clearance: 0.0,
                effect: ObstacleEffect::Block,
                owner: 1,
                carve: true,
            };
            if let Ok(id) = nav.add_obstacle(state.active_map(), obs) {
                state.demo_obstacle = Some(id);
            }
        }
        let m = state.active_map();
        state.pending_overlay_replan = Some((m, nav.overlay_revision(m)));
    }
    cx.resources.insert(state);
}

/// Toggle the door link (`link_id = 10`) in `TopDown2DRoom` (`E` key).
pub fn toggle_topdown_door(cx: &mut Ctx<'_>) {
    let Some(mut state) = cx.resources.remove::<DemoState>() else { return };
    if let Some(nav) = cx.resources.get_mut::<Navigation>() {
        state.topdown_door_open = !state.topdown_door_open;
        let map = state.maps[DemoScene::TopDown2DRoom.index()];
        let _ = nav.set_link_enabled(map, TOPDOWN_DOOR_LINK_ID, state.topdown_door_open);
        if state.scene == DemoScene::TopDown2DRoom {
            state.pending_overlay_replan = Some((map, nav.overlay_revision(map)));
        }
    }
    cx.resources.insert(state);
}
