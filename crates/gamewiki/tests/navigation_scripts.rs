//! Executes the Büke navigation examples from `docs/gamewiki/buke/navigation.md` and
//! `docs/gamewiki/buke/recipes.md` against a real headless engine.

mod common;

use std::fs;

use efeengine_core::efa::asm::MemSource;
use efeengine_core::math::vec2;
use efeengine_core::mods::{LoadInput, PresetPolicy};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_navigation::{
    ActionKind, AgentProfile, NavAgent, NavFilter, NavGoal, NavGraphBuilder, NavMode, NavPoint, NavPosition, NavSteering, Navigation,
    NavigationPlugin, Quantizer, TransitionSpec,
};

const DT: f64 = 1.0 / 60.0;

fn extract_block(note: &str, heading: &str, fence: &str) -> String {
    let text = fs::read_to_string(common::wiki().join(note)).unwrap_or_else(|e| panic!("{note}: {e}"));
    let start = text.find(heading).unwrap_or_else(|| panic!("missing heading `{heading}` in {note}"));
    let rest = &text[start..];
    let marker = format!("```{fence}\n");
    let code_start = rest.find(&marker).unwrap_or_else(|| panic!("missing `{fence}` block under `{heading}` in {note}")) + marker.len();
    let code_end = rest[code_start..].find("\n```").unwrap_or_else(|| panic!("unclosed block under `{heading}` in {note}")) + code_start;
    rest[code_start..code_end].to_owned()
}

fn logs(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Info).map(|l| l.text.clone()).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

fn arena_map() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let r0 = b
        .add_polygon(
            &[NavPoint::Two(vec2(0.0, 0.0)), NavPoint::Two(vec2(12.0, 0.0)), NavPoint::Two(vec2(12.0, 6.0)), NavPoint::Two(vec2(0.0, 6.0))],
            0,
        )
        .expect("poly");
    let _ = r0;
    b.build().expect("mesh")
}

fn door_map() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let a = b
        .add_polygon(
            &[NavPoint::Two(vec2(0.0, 0.0)), NavPoint::Two(vec2(4.0, 0.0)), NavPoint::Two(vec2(4.0, 4.0)), NavPoint::Two(vec2(0.0, 4.0))],
            0,
        )
        .expect("a");
    let c = b
        .add_polygon(
            &[NavPoint::Two(vec2(6.0, 0.0)), NavPoint::Two(vec2(10.0, 0.0)), NavPoint::Two(vec2(10.0, 4.0)), NavPoint::Two(vec2(6.0, 4.0))],
            0,
        )
        .expect("c");
    b.connect_both(
        a,
        c,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(vec2(4.0, 2.0)),
            landing: NavPoint::Two(vec2(6.0, 2.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 10,
            initial_velocity: None,
            duration_ticks: 0,
            user_tag: 0,
            enabled: true,
        },
    )
    .expect("link");
    b.build().expect("mesh")
}

fn jump_and_ladder_map() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.2, 1.0, 4.0)).with_quantizer(Quantizer::meters());
    let s0 = b.add_surface(vec2(0.0, 0.0), vec2(4.0, 0.0), 1, 0).expect("s0");
    let s1 = b.add_surface(vec2(6.0, 0.0), vec2(10.0, 0.0), 2, 0).expect("s1");
    let s2 = b.add_surface(vec2(6.0, 2.0), vec2(10.0, 2.0), 3, 0).expect("s2");
    b.connect_both(
        s0,
        s1,
        TransitionSpec::Link {
            kind: ActionKind::Jump,
            takeoff: NavPoint::Two(vec2(4.0, 0.0)),
            landing: NavPoint::Two(vec2(6.0, 0.0)),
            area: 0,
            traversal_cost: 200,
            required_capabilities: 0,
            link_id: 1,
            initial_velocity: None,
            duration_ticks: 5,
            user_tag: 0,
            enabled: true,
        },
    )
    .expect("jump");
    b.connect_both(
        s1,
        s2,
        TransitionSpec::Link {
            kind: ActionKind::Ladder,
            takeoff: NavPoint::Two(vec2(8.0, 0.0)),
            landing: NavPoint::Two(vec2(8.0, 2.0)),
            area: 0,
            traversal_cost: 200,
            required_capabilities: 0,
            link_id: 2,
            initial_velocity: None,
            duration_ticks: 5,
            user_tag: 0,
            enabled: true,
        },
    )
    .expect("ladder");
    b.build().expect("mesh")
}

fn nav_engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new().with_agents().with_scripts()).expect("nav");
    e.set_mod_policy(PresetPolicy::restricted().game("nav").budget(50_000_000));
    e
}

#[test]
fn buke_navigation_script_follows_path_and_arrives() {
    let src = extract_block("buke/navigation.md", "## Complete script: follow a path on a game map", "buke script");
    let mut e = nav_engine();
    e.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("arena", arena_map()).expect("map");
    e.load_buke("walker", &src).expect("load");
    e.run_frames(150, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(logs(&e).iter().any(|l| l.contains("ARRIVED")), "logs: {:?}", logs(&e));
}

#[test]
fn buke_navigation_mod_builds_map_and_queries_link() {
    let src = extract_block("buke/navigation.md", "## Complete mod: build a map with a link and query it", "buke mod");
    let mut e = nav_engine();
    let toml =
        "[mod]\nid = \"nav_mod\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [\"nav\"]\n\n[build]\nentry = \"src/main.buke\"\n";
    let files = MemSource::new().with("mod.toml", toml).with("src/main.buke", &src);
    e.load_input(LoadInput::Folder { label: "nav_mod", files: &files, assets: &[] }).expect("load mod");
    e.run_frames(20, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(logs(&e).iter().any(|l| l.contains("PATH_OK") && l.contains("actions=1")), "logs: {:?}", logs(&e));
}

#[test]
fn buke_recipe_enemy_follows_player_runs() {
    let src = extract_block("buke/recipes.md", "## Enemy follows the player", "buke script");
    let mut e = nav_engine();
    e.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("arena", arena_map()).expect("map");
    e.load_buke("enemy", &src).expect("load");
    e.run_frames(150, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(logs(&e).iter().any(|l| l.contains("ENEMY_ARRIVED")), "logs: {:?}", logs(&e));
}

#[test]
fn buke_recipe_door_closes_the_way_runs() {
    let src = extract_block("buke/recipes.md", "## Door closes the way", "buke script");
    let mut e = nav_engine();
    {
        let nav = e.resources_mut().get_mut::<Navigation>().expect("nav");
        nav.insert_map("door_map", door_map()).expect("map");
        nav.register_filter("all", NavFilter::all()).expect("filter");
    }
    e.load_buke("door", &src).expect("load");
    e.run_frames(30, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(logs(&e).iter().any(|l| l.contains("DOOR_CLOSED status=3")), "logs: {:?}", logs(&e));
    assert!(logs(&e).iter().any(|l| l.contains("DOOR_OPEN status=1")), "logs: {:?}", logs(&e));
}

#[test]
fn buke_recipe_platformer_enemy_receives_jump_and_climb_events() {
    let src = extract_block("buke/recipes.md", "## Platformer enemy that jumps and climbs", "buke script");
    let mut e = nav_engine();
    let map = e.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("plat", jump_and_ladder_map()).expect("map");
    e.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(vec2(1.0, 0.0)), grounded: true },
        NavGoal { position: NavPoint::Two(vec2(9.0, 2.0)), allow_partial: false },
    ));
    e.add_system(Stage::FixedUpdate, |cx| {
        let dt = cx.time.fixed_delta();
        for (pos, steer) in cx.world.query_mut::<(&mut NavPosition, &NavSteering)>() {
            let p = pos.feet.as_two().unwrap_or(vec2(0.0, 0.0));
            let next = if let Some(act) = steer.action {
                act.action.landing.as_two().unwrap_or(p)
            } else {
                p + steer.direction.as_two().unwrap_or(vec2(0.0, 0.0)) * 8.0 * dt
            };
            pos.feet = NavPoint::Two(next);
            pos.grounded = true;
        }
    })
    .order(order::EARLY + 41);
    e.load_buke("plat_anim", &src).expect("load");
    e.run_frames(120, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    let out = logs(&e);
    assert!(out.iter().any(|l| l.contains("ANIM_START=jump")), "logs: {out:?}");
    assert!(out.iter().any(|l| l.contains("ANIM_START=climb")), "logs: {out:?}");
    assert!(out.iter().any(|l| l.contains("ANIM_FINISH=walk")), "logs: {out:?}");
    assert!(out.iter().any(|l| l.contains("ANIM_IDLE")), "logs: {out:?}");
}
