//! End-to-end script & mod tests for WP12 part 1: obstacles, link switches, agent steering/state,
//! finish/fail action, host-only events, VALID_BLOCKED, ownership isolation and mod unload cleanup.

use efeengine_core::efa::asm::MemSource;
use efeengine_core::math::{Vec2, Vec3};
use efeengine_core::mods::{LoadInput, PresetPolicy};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_navigation::scripting::{AGENT_ACTING, AGENT_ARRIVED, AGENT_MOVING, ERR_DENIED, ERR_INVALID_HANDLE, VALID_BLOCKED, VALID_OK};
use efeengine_navigation::{
    ActionKind, AgentProfile, NavAgent, NavAgents, NavConfig, NavFilter, NavGoal, NavGraphBuilder, NavMode, NavPoint, NavPosition,
    Navigation, NavigationPlugin, Quantizer, TransitionSpec,
};

const DT: f64 = 1.0 / 60.0;

fn engine_with_all() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::with_config(NavConfig::default()).with_agents().with_scripts()).expect("nav plugin");
    e.set_mod_policy(PresetPolicy::restricted().with("nav").with("engine.events").budget(50_000_000));
    e
}

fn logs(e: &Engine) -> Vec<(LogLevel, String)> {
    e.scripting().log_lines().map(|l| (l.level, l.text.clone())).collect()
}

fn infos(e: &Engine, needle: &str) -> Vec<String> {
    logs(e).into_iter().filter(|(l, m)| *l == LogLevel::Info && m.contains(needle)).map(|(_, m)| m).collect()
}

fn errors(e: &Engine) -> Vec<String> {
    logs(e).into_iter().filter(|(l, _)| *l == LogLevel::Error).map(|(_, m)| m).collect()
}

fn buke_mod(id: &str, main: &str) -> MemSource {
    let toml = format!(
        "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [\"nav\"]\n\n[build]\nentry = \"src/main.buke\"\n"
    );
    MemSource::new().with("mod.toml", &toml).with("src/main.buke", main)
}

fn rect_2d(x0: f32, y0: f32, x1: f32, y1: f32) -> [NavPoint; 4] {
    [NavPoint::Two(Vec2::new(x0, y0)), NavPoint::Two(Vec2::new(x1, y0)), NavPoint::Two(Vec2::new(x1, y1)), NavPoint::Two(Vec2::new(x0, y1))]
}

fn rect_3d(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> [NavPoint; 4] {
    [
        NavPoint::Three(Vec3::new(x0, y, z1)),
        NavPoint::Three(Vec3::new(x1, y, z1)),
        NavPoint::Three(Vec3::new(x1, y, z0)),
        NavPoint::Three(Vec3::new(x0, y, z0)),
    ]
}

fn door_map_2d() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let l = b.add_polygon(&rect_2d(0.0, 0.0, 6.0, 4.0), 0).unwrap();
    let r = b.add_polygon(&rect_2d(8.0, 0.0, 14.0, 4.0), 0).unwrap();
    b.connect_both(
        l,
        r,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(Vec2::new(6.0, 2.0)),
            landing: NavPoint::Two(Vec2::new(8.0, 2.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 10,
            initial_velocity: None,
            duration_ticks: 10,
            user_tag: 77,
            enabled: true,
        },
    )
    .unwrap();
    b.build().unwrap()
}

fn room_3d() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    let a = b.add_polygon(&rect_3d(0.0, 0.0, 10.0, 10.0, 0.0), 0).unwrap();
    let c = b.add_polygon(&rect_3d(12.0, 0.0, 22.0, 10.0, 0.0), 0).unwrap();
    b.connect_both(
        a,
        c,
        TransitionSpec::Link {
            kind: ActionKind::Jump,
            takeoff: NavPoint::Three(Vec3::new(10.0, 0.0, 5.0)),
            landing: NavPoint::Three(Vec3::new(12.0, 0.0, 5.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0,
            link_id: 50,
            initial_velocity: None,
            duration_ticks: 10,
            user_tag: 88,
            enabled: true,
        },
    )
    .unwrap();
    b.build().unwrap()
}

#[test]
fn trusted_script_exercises_all_obstacle_and_link_functions_and_valid_blocked() {
    let mut e = engine_with_all();
    {
        let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
        nav.insert_map("m2", door_map_2d()).unwrap();
        nav.insert_map("m3", room_3d()).unwrap();
        nav.register_filter("all", NavFilter::all()).unwrap();
    }
    let src = r#"
import nav
var tick := 0
var req := 0
var d2 := 0
var b2 := 0
var c3 := 0
var b3 := 0
var m2 := 0
var m3 := 0
var flt := 0

func frame(dt: float):
    tick += 1
    if tick == 1:
        m2 = nav.map("m2")
        m3 = nav.map("m3")
        flt = nav.filter("all")
        req = nav.path2(m2, Vec2(2.0, 2.0), Vec2(12.0, 2.0), flt, false)
        d2 = nav.add_disc2(m2, Vec2(7.0, 2.0), 0.5, 0.0, 0)
        b2 = nav.add_box2(m2, Vec2(50.0, 50.0), Vec2(1.0, 1.0), 0.25, 0.0, 512)
        c3 = nav.add_cylinder3(m3, Vec3(15.0, 0.0, 5.0), 1.0, 2.0, 0.0, 0)
        b3 = nav.add_box3(m3, Vec3(50.0, 1.0, 5.0), Vec3(1.0, 1.0, 1.0), 0.0, 0.0, 0.0, 1.0, 0.0, 0)
        print(f"ADDED d2={d2 > 0} b2={b2 > 0} c3={c3 > 0} b3={b3 > 0}")
        return
    if tick == 5:
        print(f"VALID_BEFORE={nav.valid(req, 0)}")
        print(f"MOVE_D2={nav.move_disc2(d2, Vec2(50.0, 50.0), 0.5)}")
        print(f"MOVE_B2={nav.move_box2(b2, Vec2(52.0, 50.0), Vec2(1.0, 1.0), 0.5)}")
        print(f"MOVE_C3={nav.move_cylinder3(c3, Vec3(55.0, 0.0, 5.0), 1.0, 2.0)}")
        print(f"MOVE_B3={nav.move_box3(b3, Vec3(60.0, 1.0, 5.0), Vec3(1.0, 1.0, 1.0), 0.0, 0.0, 0.0, 1.0)}")
        return
    if tick == 9:
        print(f"VALID_AFTER_MOVE={nav.valid(req, 0)}")
        print(f"LINK_OFF={nav.set_link_enabled(m2, 10, false)}")
        return
    if tick == 13:
        print(f"VALID_AFTER_LINK_OFF={nav.valid(req, 0)}")
        print(f"REM={nav.remove_obstacle(d2)},{nav.remove_obstacle(b2)},{nav.remove_obstacle(c3)},{nav.remove_obstacle(b3)}")
        print(f"LINK_ON={nav.set_link_enabled(m2, 10, true)}")
"#;
    let files = MemSource::new().with("main.buke", src);
    e.load_input(LoadInput::Buke { name: "game_obs", files: &files, root: "main.buke" }).expect("load game script");
    e.run_frames(16, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "ADDED d2=true b2=true c3=true b3=true").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, &format!("VALID_BEFORE={VALID_BLOCKED}")).is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "MOVE_D2=0").is_empty() && !infos(&e, "MOVE_B2=0").is_empty());
    assert!(!infos(&e, "MOVE_C3=0").is_empty() && !infos(&e, "MOVE_B3=0").is_empty());
    assert!(!infos(&e, &format!("VALID_AFTER_MOVE={VALID_OK}")).is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "LINK_OFF=0").is_empty());
    assert!(!infos(&e, &format!("VALID_AFTER_LINK_OFF={VALID_BLOCKED}")).is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "REM=0,0,0,0").is_empty());
    assert_eq!(e.resources().get::<Navigation>().unwrap().obstacle_count(), 0);
}

#[test]
fn mod_permissions_cross_owner_isolation_and_unload_cleanup() {
    let mut e = engine_with_all();
    {
        let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
        nav.insert_map("game2", door_map_2d()).unwrap();
    }
    let game2 = e.resources().get::<Navigation>().unwrap().map("game2").unwrap();
    let ent = e.world_mut().spawn((
        NavAgent::new(1, game2),
        NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));

    let mod_a = buke_mod(
        "mod_a",
        r#"
import nav
var obs := 0
var started := false
@provide
func leak_obs() -> i64:
    return obs
func frame(dt: float):
    if started:
        return
    started = true
    var gm := nav.map("game2")
    var deny_obs := nav.add_disc2(gm, Vec2(7.0, 2.0), 0.5, 0.0, 0)
    var deny_lnk := nav.set_link_enabled(gm, 10, false)
    print(f"DENY gm_obs={deny_obs} gm_lnk={deny_lnk}")
    var mm := nav.create_graph(1, 0.4)
    nav.add_quad2(mm, Vec2(0.0, 0.0), Vec2(6.0, 0.0), Vec2(6.0, 4.0), Vec2(0.0, 4.0), 0)
    nav.build_map(mm)
    obs = nav.add_disc2(mm, Vec2(3.0, 2.0), 0.5, 0.0, 0)
    print(f"OWN_OBS ok={obs > 0}")
"#,
    );
    let mod_b = MemSource::new()
        .with("mod.toml", "[mod]\nid = \"mod_b\"\nversion = \"0.1.0\"\n\n[dependencies]\nmod_a = \"*\"\n\n[permissions]\nnamespaces = [\"nav\"]\n\n[build]\nentry = \"src/main.buke\"\n")
        .with("src/main.buke", r#"
import nav
from mod_a import leak_obs
var done := false
func frame(dt: float):
    if done:
        return
    var stolen := leak_obs()
    if stolen <= 0:
        return
    done = true
    var mv := nav.move_disc2(stolen, Vec2(1.0, 1.0), 0.5)
    var rm := nav.remove_obstacle(stolen)
    print(f"THEFT mv={mv} rm={rm}")
"#,
    );
    let mod_c = MemSource::new()
        .with(
            "mod.toml",
            "[mod]\nid = \"mod_c\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [\"nav\", \"engine.events\"]\n\n[build]\nentry = \"src/main.buke\"\n",
        )
        .with(
            "src/main.buke",
            r#"
from engine import events, NavActionStartedEvent
import nav
var done := false
func frame(dt: float):
    if done:
        return
    for ev in events.read(NavActionStartedEvent):
        done = true
        var fin := nav.finish_action(ev.entity, ev.serial)
        var fal := nav.fail_action(ev.entity, ev.serial)
        print(f"DENY_ACT fin={fin} fal={fal}")
"#,
        );
    let _ = ent;
    let id_a = e.load_input(LoadInput::Folder { label: "mod_a", files: &mod_a, assets: &[] }).expect("load mod_a");
    let id_b = e.load_input(LoadInput::Folder { label: "mod_b", files: &mod_b, assets: &[] }).expect("load mod_b");
    let _id_c = e.load_input(LoadInput::Folder { label: "mod_c", files: &mod_c, assets: &[] }).expect("load mod_c");
    e.run_frames(6, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, &format!("DENY gm_obs={ERR_DENIED} gm_lnk={ERR_DENIED}")).is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "OWN_OBS ok=true").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, &format!("THEFT mv={ERR_INVALID_HANDLE} rm={ERR_INVALID_HANDLE}")).is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, &format!("DENY_ACT fin={ERR_DENIED} fal={ERR_DENIED}")).is_empty(), "logs: {:?}", logs(&e));
    assert_eq!(e.resources().get::<Navigation>().unwrap().obstacle_count(), 1);

    // Unloading mod_a MUST remove its obstacle from Navigation!
    e.unload_module(id_b.id()).expect("unload mod_b");
    e.unload_module(id_a.id()).expect("unload mod_a");
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<Navigation>().unwrap().obstacle_count(), 0);
}

#[test]
fn trusted_script_reads_agent_steering_receives_events_and_finishes_or_fails_action() {
    let mut e = engine_with_all();
    let m2 = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("door2", door_map_2d()).unwrap();
    let m3 = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("room3", room_3d()).unwrap();
    let ent2 = e.world_mut().spawn((
        NavAgent { auto_finish: false, action_timeout_ticks: Some(0), ..NavAgent::new(1, m2) },
        NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));
    let ent3 = e.world_mut().spawn((
        NavAgent::new(2, m3),
        NavPosition { feet: NavPoint::Three(Vec3::new(10.0, 0.0, 5.0)), grounded: true },
        NavGoal { position: NavPoint::Three(Vec3::new(18.0, 0.0, 5.0)), allow_partial: false },
    ));
    let b2 = efeengine_core::ecs::entity_to_bits(ent2);
    let b3 = efeengine_core::ecs::entity_to_bits(ent3);

    // Note: pass entity bits via engine.world lookup — find the entities in Büke via NavActionStartedEvent / query?
    // Even simpler: test direct trusted script receiving nav.action_started, nav.action_finished and nav.arrived!
    let src = format!(
        r#"
from engine import events, NavActionStartedEvent, NavActionFinishedEvent, NavArrivedEvent
import nav

var tick := 0

func frame(dt: float):
    tick += 1
    for ev in events.read(NavActionStartedEvent):
        var st := nav.agent_state(ev.entity)
        var s2 := nav.agent_steering2(ev.entity)
        if st == {AGENT_ACTING} and s2.status == 0 and s2.has_action == 1 and s2.action_serial == ev.serial:
            var rc := nav.finish_action(ev.entity, ev.serial)
            print(f"FINISHED_CALL rc={{rc}} ser={{ev.serial}} tag={{ev.user_tag}}")
    for ev in events.read(NavActionFinishedEvent):
        print(f"GOT_FINISHED res={{ev.result}} tag={{ev.user_tag}}")
    for ev in events.read(NavArrivedEvent):
        print(f"GOT_ARRIVED partial={{ev.partial}}")
"#
    );
    let _ = (b2, b3, AGENT_MOVING, AGENT_ARRIVED);
    let files = MemSource::new().with("main.buke", &src);
    e.load_input(LoadInput::Buke { name: "agent_ev", files: &files, root: "main.buke" }).expect("load agent_ev");
    e.run_frames(8, DT);
    // Move ent2 to goal so NavArrivedEvent fires too.
    e.world_mut().get::<&mut NavPosition>(ent2).unwrap().feet = NavPoint::Two(Vec2::new(12.0, 2.0));
    e.run_frames(4, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "FINISHED_CALL rc=0").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "GOT_FINISHED res=0 tag=77").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "GOT_ARRIVED partial=0").is_empty(), "logs: {:?}", logs(&e));
    assert_eq!(e.resources().get::<NavAgents>().unwrap().state(ent3), Some(efeengine_navigation::FollowerState::Acting));
}

#[test]
fn trusted_script_steering3_fail_action_path_failed_and_host_only_event_trap() {
    let mut e = engine_with_all();
    let m3 = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("room3", room_3d()).unwrap();
    let m2 = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("door2", door_map_2d()).unwrap();
    e.world_mut().spawn((
        NavAgent::new(10, m3),
        NavPosition { feet: NavPoint::Three(Vec3::new(10.0, 0.0, 5.0)), grounded: true },
        NavGoal { position: NavPoint::Three(Vec3::new(18.0, 0.0, 5.0)), allow_partial: false },
    ));
    let _door_ag = e.world_mut().spawn((
        NavAgent { auto_finish: false, action_timeout_ticks: Some(0), ..NavAgent::new(11, m2) },
        NavPosition { feet: NavPoint::Two(Vec2::new(6.0, 2.0)), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(12.0, 2.0)), allow_partial: false },
    ));
    // Spawn an agent with invalid map to trigger nav.path_failed.
    e.world_mut().spawn((
        NavAgent::new(12, efeengine_navigation::MapId::INVALID),
        NavPosition { feet: NavPoint::Two(Vec2::ZERO), grounded: true },
        NavGoal { position: NavPoint::Two(Vec2::new(1.0, 0.0)), allow_partial: false },
    ));
    let src = r#"
from engine import events, NavActionStartedEvent, NavActionFinishedEvent, NavPathFailedEvent
import nav
var failed_once := false
func frame(dt: float):
    for ev in events.read(NavActionStartedEvent):
        if ev.user_tag == 88:
            var s3 := nav.agent_steering3(ev.entity)
            if s3.status == 0 and s3.has_action == 1:
                print(f"STEER3_OK target_x={s3.target.x} serial={s3.action_serial == ev.serial}")
        elif not failed_once:
            failed_once = true
            var rc := nav.fail_action(ev.entity, ev.serial)
            print(f"FAIL_CALL rc={rc}")
    for ev in events.read(NavActionFinishedEvent):
        print(f"FAIL_EV res={ev.result}")
    for ev in events.read(NavPathFailedEvent):
        print(f"PATH_FAILED reason={ev.reason}")
"#;
    let files = MemSource::new().with("main.buke", src);
    e.load_input(LoadInput::Buke { name: "fail_ev", files: &files, root: "main.buke" }).expect("load fail_ev");
    e.run_frames(8, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "STEER3_OK target_x=12.0 serial=true").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "FAIL_CALL rc=0").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "FAIL_EV res=1").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "PATH_FAILED reason=-1").is_empty(), "logs: {:?}", logs(&e));

    // Verify agent_steering3 on the 3D agent from a trusted script.
    let ent3_bits =
        efeengine_core::ecs::entity_to_bits(e.world().query::<(Entity, &NavAgent)>().iter().find(|(_, a)| a.stable_id == 10).unwrap().0);
    let _ = ent3_bits;
    // Check host-only event sending traps!
    let trap_src = r"
from engine import events, NavArrivedEvent
func frame(dt: float):
    events.send(NavArrivedEvent(stable_id = 1, partial = 0))
";
    let trap_files = MemSource::new().with("main.buke", trap_src);
    let mut e2 = engine_with_all();
    e2.load_input(LoadInput::Buke { name: "trap_ev", files: &trap_files, root: "main.buke" }).expect("load trap_ev");
    e2.run_frames(3, DT);
    assert!(!errors(&e2).is_empty(), "sending host-only NavArrivedEvent from script must trap/error");
}

#[test]
fn an_obstacle_replaced_in_one_frame_leaves_nothing_behind() {
    let mut e = engine_with_all();
    e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("m2", door_map_2d()).unwrap();
    let src = r#"
import nav
var tick := 0
var old := 0

func frame(dt: float):
    tick += 1
    var m := nav.map("m2")
    if tick == 1:
        old = nav.add_disc2(m, Vec2(7.0, 2.0), 0.5, 0.0, 0)
    if tick == 5:
        # The new obstacle takes the slot of the one that was removed just before it.
        nav.remove_obstacle(old)
        old = nav.add_disc2(m, Vec2(50.0, 2.0), 0.5, 0.0, 0)
        # Added and removed before the navigation saw it.
        nav.remove_obstacle(nav.add_disc2(m, Vec2(7.0, 2.0), 0.5, 0.0, 0))
"#;
    let files = MemSource::new().with("main.buke", src);
    e.load_input(LoadInput::Buke { name: "game_obs", files: &files, root: "main.buke" }).expect("load game script");
    e.run_frames(4, DT);
    let blocked = |e: &Engine| {
        let nav = e.resources().get::<Navigation>().unwrap();
        let snapshot = nav.snapshot(nav.map("m2").unwrap()).unwrap();
        let link = snapshot.mesh().transitions().iter().find(|t| t.link_id == 10).unwrap();
        snapshot.overlay().is_some_and(|o| !o.is_transition_enabled(link))
    };
    assert!(blocked(&e));
    e.run_frames(4, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert_eq!(e.resources().get::<Navigation>().unwrap().obstacle_count(), 1);
    assert!(!blocked(&e), "the removed obstacle still closes the door");
}

#[test]
fn set_obstacle_carve_carve_status_and_mod_denied_on_game_map() {
    use efeengine_navigation::{
        BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeSchedulerConfig, CarveConfig, NavCarving, Polygon2,
        TopDownBakeConfig, TopDownInput,
    };

    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    let build_cfg = BakeSchedulerConfig { use_workers: false, cooperative_budget: BakeBudget::work(100_000), ..Default::default() };
    e.add_plugin(
        NavigationPlugin::with_config(NavConfig::default())
            .with_build_config(build_cfg)
            .with_carving(CarveConfig { settle_ticks: 1, max_obstacles_per_map: 16 })
            .with_scripts(),
    )
    .expect("nav plugin");
    e.set_mod_policy(PresetPolicy::restricted().with("nav").budget(50_000_000));

    let input = TopDownInput { walkable: vec![Polygon2::rect(0.0, 0.0, 10.0, 10.0, 0, 1)], ..Default::default() };
    let cfg = BakeConfig::top_down(0.35).with_top_down(TopDownBakeConfig::new(0.35).with_cell_sizes(0.25, 4.0));
    let mut job = BakeJob::new(BakeInput::TopDown2D(input.clone()), cfg, BakeLimits::default()).unwrap();
    let mesh = loop {
        if let BakeProgress::Complete(b) = job.step(BakeBudget::unlimited()).unwrap() {
            break b.mesh;
        }
    };
    let map = e.resources_mut().get_mut::<Navigation>().unwrap().insert_map("carve_m", mesh).unwrap();
    {
        let mut carving = e.resources_mut().remove::<NavCarving>().unwrap();
        carving
            .register_source(&e.resources().get::<Navigation>().unwrap(), map, BakeInput::TopDown2D(input), cfg, BakeLimits::default())
            .unwrap();
        e.resources_mut().insert(carving);
    }

    // Trusted script creates a blocking obstacle, enables carve, and observes carve_status.
    let trusted_src = r#"
import nav
var tick := 0
var obs := 0
var cost_obs := 0
var saw_set := 0
var saw_cost_err := 0

func frame(dt: float):
    tick += 1
    var m := nav.map("carve_m")
    if tick == 1:
        obs = nav.add_box2(m, Vec2(5.0, 5.0), Vec2(0.5, 0.5), 0.0, 0.0, 0)
        cost_obs = nav.add_box2(m, Vec2(2.0, 2.0), Vec2(0.5, 0.5), 0.0, 0.0, 512)
        saw_set = nav.set_obstacle_carve(obs, true)
        saw_cost_err = nav.set_obstacle_carve(cost_obs, true)
        print("SET:" + str(saw_set) + ":COST:" + str(saw_cost_err))
    if tick == 2 or tick == 12:
        print("CS:" + str(tick) + ":" + str(nav.carve_status(m)))
"#;
    let trusted_files = MemSource::new().with("main.buke", trusted_src);
    e.load_input(LoadInput::Buke { name: "trusted_carve", files: &trusted_files, root: "main.buke" }).expect("load trusted");

    // Untrusted mod cannot toggle carve on a game map (denied) and gets ERR_INVALID_HANDLE for foreign obstacle.
    let mod_src = r#"
import nav
var tick := 0

func frame(dt: float):
    tick += 1
    if tick == 1:
        var gm := nav.map("carve_m")
        var denied_add := nav.add_disc2(gm, Vec2(3.0, 3.0), 0.4, 0.0, 0)
        # Try toggling carve on a forged handle and reading carve_status on the game map.
        var bad := nav.set_obstacle_carve(99999, true)
        var own_m := nav.create_graph(1, 0.35)
        var _p := nav.add_quad2(own_m, Vec2(0.0, 0.0), Vec2(4.0, 0.0), Vec2(4.0, 4.0), Vec2(0.0, 4.0), 0)
        nav.build_map(own_m)
        var own_obs := nav.add_disc2(own_m, Vec2(2.0, 2.0), 0.3, 0.0, 0)
        var own_ok := nav.set_obstacle_carve(own_obs, true)
        print("MOD:" + str(denied_add) + ":" + str(bad) + ":" + str(own_ok) + ":" + str(nav.carve_status(gm)))
"#;
    let mod_files = buke_mod("untrusted_carve", mod_src);
    e.load_input(LoadInput::Folder { label: "untrusted_carve", files: &mod_files, assets: &[] }).expect("load mod");

    e.run_frames(20, DT);
    assert!(errors(&e).is_empty(), "unexpected script errors: {:?}", errors(&e));
    let set_lines = infos(&e, "SET:");
    assert!(set_lines.iter().any(|l| l.contains("SET:0:COST:-5")), "got {set_lines:?}");
    let cs_lines = infos(&e, "CS:12:");
    assert!(cs_lines.iter().any(|l| l.contains("CS:12:0")), "expected CARVE_IDLE after settle/bake, got {cs_lines:?}");
    let mod_lines = infos(&e, "MOD:");
    assert!(mod_lines.iter().any(|l| l.contains(&format!("MOD:{ERR_DENIED}:{ERR_INVALID_HANDLE}:0:"))), "got {mod_lines:?}");
    assert!(e.resources().get::<Navigation>().unwrap().map_revision(map).unwrap() >= 2, "trusted script carve did not publish");
}
