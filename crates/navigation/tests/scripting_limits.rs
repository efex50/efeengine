//! Security, quota, isolation, reload/unload, trap and frame-rate tests for the `nav` namespace.

use efeengine_core::efa::asm::MemSource;
use efeengine_core::math::Vec2;
use efeengine_core::mods::{LoadInput, Preset, PresetPolicy};
use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_navigation::scripting::{ERR_INVALID_HANDLE, ERR_LIMIT, ERR_WRONG_DIMENSION, NavScripts};
use efeengine_navigation::{AgentProfile, NavGraphBuilder, NavMode, NavPoint, Navigation, NavigationPlugin, TransitionSpec};

const DT: f64 = 1.0 / 60.0;

fn engine_with_policy() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new().with_scripts()).expect("nav plugin");
    e.set_mod_policy(PresetPolicy::restricted().game("nav").budget(50_000_000));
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

fn buke_mod(id: &str, perms: &[&str], main: &str) -> MemSource {
    let list = perms.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(", ");
    let toml = format!(
        "[mod]\nid = \"{id}\"\nversion = \"0.1.0\"\n\n[permissions]\nnamespaces = [{list}]\n\n[build]\nentry = \"src/main.buke\"\n"
    );
    MemSource::new().with("mod.toml", &toml).with("src/main.buke", main)
}

#[test]
fn preset_policy_does_not_grant_nav_silently() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new().with_scripts()).expect("nav plugin");
    e.set_mod_policy(PresetPolicy::new(Preset::Trusted));
    let files = buke_mod("m", &["nav"], "import nav\nfunc frame(dt: float):\n    nav.create_graph(1, 0.5)\n");
    let res = e.load_input(LoadInput::Folder { label: "m", files: &files, assets: &[] });
    assert!(res.is_err(), "Preset::Trusted must not grant `nav` without explicit .game(\"nav\")");
}

#[test]
fn cross_module_handle_forgery_and_wrong_dimension_are_rejected() {
    let mut e = engine_with_policy();
    {
        let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
        let a = b.add_waypoint(NavPoint::Two(Vec2::ZERO), 0).unwrap();
        let c = b.add_waypoint(NavPoint::Two(Vec2::new(4.0, 0.0)), 0).unwrap();
        b.connect_both(a, c, TransitionSpec::waypoint_edge()).unwrap();
        nav.insert_map("arena", b.build().unwrap()).unwrap();
    }

    let mod_a = buke_mod(
        "mod_a",
        &["nav"],
        "
import nav
var h := 0
var r := 0
var started := false
@provide
func leak_req() -> i64:
    return r
func frame(dt: float):
    if started:
        return
    started = true
    h = nav.map(\"arena\")
    r = nav.path2(h, Vec2(0.0, 0.0), Vec2(4.0, 0.0), 0, false)
    var wrong := nav.path3(h, Vec3(0.0, 0.0, 0.0), Vec3(4.0, 0.0, 0.0), 0, false)
    if wrong == -7:
        print(\"WRONG_DIM_OK\")
",
    );
    let mod_b = MemSource::new()
        .with(
            "mod.toml",
            "[mod]\nid = \"mod_b\"\nversion = \"0.1.0\"\n\n[dependencies]\nmod_a = \"*\"\n\n[permissions]\nnamespaces = [\"nav\"]\n\n[build]\nentry = \"src/main.buke\"\n",
        )
        .with(
            "src/main.buke",
            "
import nav
from mod_a import leak_req
var checked := false
func frame(dt: float):
    if checked:
        return
    var stolen := leak_req()
    if stolen > 0:
        checked = true
        var st := nav.status(stolen)
        var cn := nav.cancel(stolen)
        var rl := nav.release(stolen)
        print(f\"FORGE st={st} cn={cn} rl={rl}\")
",
        );

    e.load_input(LoadInput::Folder { label: "mod_a", files: &mod_a, assets: &[] }).expect("mod_a");
    e.load_input(LoadInput::Folder { label: "mod_b", files: &mod_b, assets: &[] }).expect("mod_b");
    e.run_frames(5, DT);

    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "WRONG_DIM_OK").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "FORGE st=-1 cn=-1 rl=-1").is_empty(), "logs: {:?}", logs(&e));

    let scripts = e.resources().get::<NavScripts>().unwrap();
    let vs = scripts.violations();
    assert!(vs.iter().any(|v| v.code == ERR_INVALID_HANDLE && v.module == "mod_b"), "violations: {vs:?}");
    assert!(vs.iter().any(|v| v.code == ERR_WRONG_DIMENSION && v.module == "mod_a"), "violations: {vs:?}");
}

#[test]
fn quotas_enforced_and_repeated_reads_do_not_grow_retained_bytes() {
    let mut e = engine_with_policy();
    {
        let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5));
        let a = b.add_waypoint(NavPoint::Two(Vec2::ZERO), 0).unwrap();
        let c = b.add_waypoint(NavPoint::Two(Vec2::new(4.0, 0.0)), 0).unwrap();
        b.connect_both(a, c, TransitionSpec::waypoint_edge()).unwrap();
        nav.insert_map("arena", b.build().unwrap()).unwrap();
    }

    let quota_mod = buke_mod(
        "quota_mod",
        &["nav"],
        "
import nav
var m := 0
var r := 0
var frame_n := 0
var started := false
var reads_done := false
func frame(dt: float):
    frame_n += 1
    if not started:
        started = true
        m = nav.map(\"arena\")
        var last := 0
        for i in 0..20:
            last = nav.path2(m, Vec2(0.0, 0.0), Vec2(4.0, 0.0), 0, false)
            if i == 0:
                r = last
        var huge_near := nav.nearest2(m, Vec2(0.0, 0.0), 100.0, 0.0, 0.0, 0)
        print(f\"QUOTA last={last} huge={huge_near}\")
        var map_last := 0
        for i in 0..10:
            map_last = nav.create_graph(1, 0.5)
        print(f\"MAPLIM last={map_last}\")
        return
    if r > 0 and nav.status(r) == 1 and not reads_done:
        for i in 0..500:
            var p := nav.point2(r, 0)
            if p.status != 0:
                break
        if frame_n >= 4:
            reads_done = true
            print(\"READS_OK\")
",
    );
    e.load_input(LoadInput::Folder { label: "quota_mod", files: &quota_mod, assets: &[] }).expect("load quota_mod");
    e.run_frames(6, DT);

    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "QUOTA last=-3 huge=-3").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "MAPLIM last=-3").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "READS_OK").is_empty(), "logs: {:?}", logs(&e));

    let mid = e.scripting().module_id("quota_mod").unwrap().0;
    let bytes_before = e.resources().get::<NavScripts>().unwrap().retained_bytes(mid);
    e.run_frames(5, DT);
    let bytes_after = e.resources().get::<NavScripts>().unwrap().retained_bytes(mid);
    assert_eq!(bytes_before, bytes_after, "repeated reads grew retained bytes from {bytes_before} to {bytes_after}");

    let vs = e.resources().get::<NavScripts>().unwrap().violations();
    assert!(vs.iter().any(|v| v.code == ERR_LIMIT), "violations: {vs:?}");
}

#[test]
fn unload_reload_and_trap_leave_no_leaked_maps_or_requests() {
    let mut e = engine_with_policy();
    let files = buke_mod(
        "leaky",
        &["nav"],
        "
import nav
var m := 0
var r := 0
var ticks := 0
func init():
    m = nav.create_graph(1, 0.5)
    var a := nav.add_waypoint2(m, Vec2(0.0, 0.0), 0)
    var b := nav.add_waypoint2(m, Vec2(4.0, 0.0), 0)
    nav.connect(m, a, b, true, 0)
    nav.build_map(m)
    r = nav.path2(m, Vec2(0.0, 0.0), Vec2(4.0, 0.0), 0, false)
func frame(dt: float):
    ticks += 1
    if ticks == 3:
        var d := {\"k\": 1}
        print(d[\"missing\"])
",
    );
    let _id = e.load_input(LoadInput::Folder { label: "leaky", files: &files, assets: &[] }).expect("load leaky");
    e.run_frames(5, DT);

    // After trap, Navigation resource is intact and requests/maps remain tracked until reload/unload.
    assert!(!errors(&e).is_empty(), "expected runtime trap error");
    assert!(e.resources().get::<Navigation>().is_some());
    assert_eq!(e.resources().get::<NavScripts>().unwrap().mod_map_count(), 1);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().outstanding_request_count(), 1);

    // Reloading cleans up the old generation's mod map and requests.
    let reloaded_files = buke_mod("leaky", &["nav"], "import nav\nfunc frame(dt: float):\n    pass\n");
    e.reload_mod_input(LoadInput::Folder { label: "leaky", files: &reloaded_files, assets: &[] }).expect("reload");
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().mod_map_count(), 0);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().outstanding_request_count(), 0);
    assert_eq!(e.resources().get::<Navigation>().unwrap().stats().maps, 0);
    assert_eq!(e.resources().get::<Navigation>().unwrap().stats().scratch_in_use, 0);

    // Load a fresh mod, build a map, then unload it completely and verify zero leftovers.
    let id2 = e
        .load_input(LoadInput::Folder {
            label: "leaky2",
            files: &buke_mod(
                "leaky2",
                &["nav"],
                "
import nav
func init():
    var m := nav.create_graph(1, 0.5)
    var a := nav.add_waypoint2(m, Vec2(0.0, 0.0), 0)
    var b := nav.add_waypoint2(m, Vec2(2.0, 0.0), 0)
    nav.connect(m, a, b, true, 0)
    nav.build_map(m)
    nav.path2(m, Vec2(0.0, 0.0), Vec2(2.0, 0.0), 0, false)
",
            ),
            assets: &[],
        })
        .expect("load leaky2");
    e.run_frames(3, DT);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().mod_map_count(), 1);
    e.unload_module(id2.id()).expect("unload leaky2");
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().mod_map_count(), 0);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().outstanding_request_count(), 0);
    assert_eq!(e.resources().get::<NavScripts>().unwrap().tracked_module_count(), 0);
    assert_eq!(e.resources().get::<Navigation>().unwrap().stats().maps, 0);
    assert_eq!(e.resources().get::<Navigation>().unwrap().stats().retained_results, 0);
}

/// A mod must learn that its map could not be built, and why: the first error, not the one that
/// `build_map` reports for the draft that was thrown away because of it.
#[test]
fn failed_map_reports_its_first_error_through_revision() {
    let mut e = engine_with_policy();
    let files = buke_mod(
        "broken",
        &["nav"],
        "
import nav
var m := 0
var ticks := 0
func init():
    m = nav.create_graph(1, 0.5)
    nav.add_waypoint2(m, Vec2(1.0e30, 0.0), 0)
    nav.build_map(m)
func frame(dt: float):
    ticks += 1
    if ticks == 3:
        print(f\"BROKEN rev={nav.revision(m)}\")
",
    );
    e.load_input(LoadInput::Folder { label: "broken", files: &files, assets: &[] }).expect("load broken");
    e.run_frames(5, DT);
    let got = infos(&e, "BROKEN rev=");
    assert_eq!(got.len(), 1, "logs: {:?}", logs(&e));
    assert!(got[0].contains("rev=-"), "a failed map must not look unfinished: {got:?}");
    assert!(!got[0].contains(&format!("rev={ERR_INVALID_HANDLE}")), "{got:?}");
    assert_eq!(e.resources().get::<Navigation>().unwrap().stats().maps, 0);
}
