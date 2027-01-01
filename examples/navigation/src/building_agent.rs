//! An ECS navigation agent that walks a round trip through the "3D building" scene: up the stairs,
//! over the bridge, down the ramp, through the door and back.
//!
//! The demo has no 3D physics, so the character is as simple as possible: it follows `NavSteering`
//! on the plane and its feet stay on the highest surface that it can step onto.

use efeengine_core::math::{Vec3, vec3};
use efeengine_core::prelude::*;
use efeengine_navigation::{AgentProfile, FollowerState, MapId, NavAgent, NavAgents, NavGoal, NavPoint, NavPosition, NavSteering};

use crate::building3d::{Solid, UPPER_Y, solids};
use crate::maps::DemoScene;
use crate::state::DemoState;

/// The goals of the round trip, in order. The agent starts at the last one.
pub const TOUR: [Vec3; 4] = [vec3(-4.0, UPPER_Y, -4.75), vec3(5.5, UPPER_Y, -4.75), vec3(-4.0, 0.0, 5.0), vec3(0.0, 0.0, 2.5)];
/// Walking speed in metres per second.
pub const SPEED: f32 = 2.5;

/// The walking agent of the building scene.
pub struct BuildingAgent {
    pub entity: Entity,
    /// Position of the feet.
    pub feet: Vec3,
    /// Index of the current goal in [`TOUR`].
    pub goal: usize,
    /// Goals reached since the start.
    pub arrivals: u32,
    solids: Vec<Solid>,
    max_step: f32,
}

/// Height of the highest surface at `(feet.x, feet.z)` that is at most `max_step` above the feet.
fn ground_height(solids: &[Solid], feet: Vec3, max_step: f32) -> Option<f32> {
    solids.iter().filter_map(|s| s.top_at(feet.x, feet.z)).filter(|&y| y <= feet.y + max_step).max_by(f32::total_cmp)
}

impl BuildingAgent {
    /// Spawn the agent on `map` and add its system.
    pub fn install(engine: &mut Engine, map: MapId) {
        let feet = TOUR[TOUR.len() - 1];
        let entity = engine.world_mut().spawn((
            NavAgent { query_extent: DemoScene::Ground3DBuilding.extent(), ..NavAgent::new(200, map) },
            NavPosition { feet: NavPoint::Three(feet), grounded: true },
            NavGoal { position: NavPoint::Three(TOUR[0]), allow_partial: false },
        ));
        let max_step = AgentProfile::ground_default().max_step;
        engine.insert_resource(Self { entity, feet, goal: 0, arrivals: 0, solids: solids(), max_step });
        engine.add_system(Stage::FixedUpdate, step).order(order::USER).name("nav_demo_building_agent");
    }
}

fn step(cx: &mut Ctx<'_>) {
    if !cx.resources.get::<DemoState>().is_some_and(|s| s.scene == DemoScene::Ground3DBuilding) {
        return;
    }
    let dt = cx.time.fixed_delta();
    let Some(mut agent) = cx.resources.remove::<BuildingAgent>() else { return };
    let arrived = cx.resources.get::<NavAgents>().is_some_and(|a| a.state(agent.entity) == Some(FollowerState::Arrived));
    if arrived && near(agent.feet, TOUR[agent.goal]) {
        agent.arrivals += 1;
        agent.goal = (agent.goal + 1) % TOUR.len();
        if let Ok(mut goal) = cx.world.get::<&mut NavGoal>(agent.entity) {
            goal.position = NavPoint::Three(TOUR[agent.goal]);
        }
    }
    let direction = cx.world.get::<&NavSteering>(agent.entity).ok().and_then(|s| s.direction.as_three()).unwrap_or(Vec3::ZERO);
    let flat = vec3(direction.x, 0.0, direction.z).normalize_or_zero();
    let next = agent.feet + flat * SPEED * dt;
    if let Some(y) = ground_height(&agent.solids, next, agent.max_step) {
        agent.feet = vec3(next.x, y, next.z);
    }
    if let Ok(mut position) = cx.world.get::<&mut NavPosition>(agent.entity) {
        position.feet = NavPoint::Three(agent.feet);
    }
    cx.resources.insert(agent);
}

/// `Arrived` still belongs to the previous goal in the tick after the goal changed.
fn near(feet: Vec3, goal: Vec3) -> bool {
    feet.distance(goal) < 0.6
}
