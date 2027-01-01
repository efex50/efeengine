//! End-to-end tests of the `nav` Büke namespace across all three navigation modes, mod-owned
//! graph and polygon map authoring, action traversal, cancellation, canonical wire vector
//! coexistence, and executing the exact runnable example from `docs/NAVIGATION.md`.

use std::fs;
use std::path::Path;

use efeengine_core::efa::asm::MemSource;
use efeengine_core::efevm::{FieldDesc, Prim, StructDesc};
use efeengine_core::math::Vec3;
use efeengine_core::mods::{Grant, LoadInput};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ensure_wire_vec};
use efeengine_navigation::{
    AgentProfile, NavExtent, NavFilter, NavGraphBuilder, NavMode, NavPoint, Navigation, NavigationPlugin, TransitionSpec,
};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    e.add_plugin(NavigationPlugin::new().with_scripts()).expect("nav plugin");
    e.set_mod_policy(|r: &efeengine_core::mods::ModRequest<'_>| {
        Ok(Grant { namespaces: r.manifest.permissions.namespaces.clone(), budget: 50_000_000, ..Grant::default() })
    });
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
fn mod_builds_waypoint_graph_and_polygon_map_with_actions_and_cancels() {
    let mut e = engine();
    let files = buke_mod(
        "builder_mod",
        &["nav"],
        "
import nav

var wp_map := 0
var wp_req := 0
var cancel_req := 0
var poly_map := 0
var poly_req := 0
var plat_map := 0
var plat_req := 0
var wp_done := false
var poly_done := false
var plat_done := false

func init():
    # 1. Ground3D waypoint graph.
    wp_map = nav.create_graph(0, 0.35)
    var a := nav.add_waypoint3(wp_map, Vec3(0.0, 0.0, 0.0), 0)
    var b := nav.add_waypoint3(wp_map, Vec3(5.0, 0.0, 0.0), 0)
    var c := nav.add_waypoint3(wp_map, Vec3(10.0, 0.0, 0.0), 0)
    nav.connect(wp_map, a, b, true, 0)
    nav.connect(wp_map, b, c, true, 0)
    nav.build_map(wp_map)
    wp_req = nav.path3(wp_map, Vec3(0.0, 0.0, 0.0), Vec3(10.0, 0.0, 0.0), 0, false)
    cancel_req = nav.path3(wp_map, Vec3(0.0, 0.0, 0.0), Vec3(10.0, 0.0, 0.0), 0, false)
    var cst := nav.cancel(cancel_req)
    var cs := nav.status(cancel_req)
    if cst == 0 and cs == 4:
        print(\"CANCEL_OK\")
    nav.release(cancel_req)

    # 2. TopDown2D convex polygon map with a jump link action.
    poly_map = nav.create_graph(1, 0.5)
    nav.add_quad2(poly_map, Vec2(0.0, 0.0), Vec2(4.0, 0.0), Vec2(4.0, 4.0), Vec2(0.0, 4.0), 0)
    nav.add_quad2(poly_map, Vec2(4.0, 0.0), Vec2(8.0, 0.0), Vec2(8.0, 4.0), Vec2(4.0, 4.0), 0)
    nav.add_quad2(poly_map, Vec2(10.0, 0.0), Vec2(14.0, 0.0), Vec2(14.0, 4.0), Vec2(10.0, 4.0), 0)
    nav.connect_shared_edges(poly_map)
    nav.add_link2(poly_map, Vec2(8.0, 2.0), Vec2(10.0, 2.0), 1, true, 50, 99, 13, 15)
    nav.build_map(poly_map)
    poly_req = nav.path2(poly_map, Vec2(1.0, 2.0), Vec2(13.0, 2.0), 0, false)

    # 3. Platform2D surface interval map with a ladder link.
    plat_map = nav.create_graph(2, 0.4)
    nav.add_surface(plat_map, Vec2(0.0, 0.0), Vec2(6.0, 0.0), 1, 0)
    nav.add_surface(plat_map, Vec2(0.0, 4.0), Vec2(6.0, 4.0), 2, 0)
    nav.add_link2(plat_map, Vec2(3.0, 0.0), Vec2(3.0, 4.0), 4, true, 10, 77, 5, 20)
    nav.build_map(plat_map)
    plat_req = nav.path2(plat_map, Vec2(1.0, 0.0), Vec2(5.0, 4.0), 0, false)

func frame(dt: float):
    if not wp_done and nav.status(wp_req) == 1:
        var cnt := nav.count(wp_req)
        var p0 := nav.point3(wp_req, 0)
        var p2 := nav.point3(wp_req, 2)
        if cnt == 3 and p0.status == 0 and p2.status == 0 and nav.valid(wp_req, 0) == 0:
            print(f\"WP3_OK cnt={cnt} rev={nav.revision(wp_map)} mode={nav.mode(wp_map)}\")
        nav.release(wp_req)
        wp_done = true
    if not poly_done and nav.status(poly_req) == 1:
        var ac := nav.action_count(poly_req)
        var act := nav.action2(poly_req, 0)
        if ac == 1 and act.status == 0 and act.kind == 1 and act.link_id == 99 and act.tag == 13 and act.duration_ticks == 15:
            print(f\"POLY2_OK ac={ac} link={act.link_id}\")
        nav.release(poly_req)
        poly_done = true
    if not plat_done and nav.status(plat_req) == 1:
        var act := nav.action2(plat_req, 0)
        if act.status == 0 and act.kind == 4 and act.link_id == 77:
            print(f\"PLAT2_OK link={act.link_id}\")
        nav.release(plat_req)
        plat_done = true
",
    );
    e.load_input(LoadInput::Folder { label: "builder_mod", files: &files, assets: &[] }).expect("load mod");
    e.run_frames(15, DT);

    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "CANCEL_OK").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "WP3_OK cnt=3 rev=1 mode=0").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "POLY2_OK ac=1 link=99").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "PLAT2_OK link=77").is_empty(), "logs: {:?}", logs(&e));
}

#[test]
fn game_map_lookup_nearest_and_canonical_wire_vec_coexistence() {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
    // Simulate physics2d/physics3d having already registered canonical wire vectors + custom struct.
    ensure_wire_vec(&mut e, 2, "efeengine-physics2d").expect("vec2");
    ensure_wire_vec(&mut e, 3, "efeengine-physics3d").expect("vec3");
    let dummy = StructDesc::new("RayHit2D", 8, 8).field(FieldDesc::new("status", 0, Prim::I32, 1));
    e.register_struct(dummy).expect("dummy");
    e.add_plugin(NavigationPlugin::new().with_scripts()).expect("nav plugin");

    {
        let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
        let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default());
        let a = b.add_waypoint(NavPoint::Three(Vec3::new(0.0, 0.0, 0.0)), 0).unwrap();
        let c = b.add_waypoint(NavPoint::Three(Vec3::new(6.0, 0.0, 0.0)), 0).unwrap();
        b.connect_both(a, c, TransitionSpec::waypoint_edge()).unwrap();
        nav.insert_map("warehouse", b.build().unwrap()).unwrap();
        nav.register_filter("infantry", NavFilter::all()).unwrap();
    }

    e.load_buke(
        "main",
        "
import nav

var m := 0
var f := 0
var req := 0
var nreq := 0
var done := 0

func frame(dt: float):
    if done == 2:
        return
    if m <= 0:
        m = nav.map(\"warehouse\")
        f = nav.filter(\"infantry\")
        if m > 0 and f > 0:
            req = nav.path3(m, Vec3(0.0, 0.0, 0.0), Vec3(6.0, 0.0, 0.0), f, false)
            nreq = nav.nearest3(m, Vec3(0.1, 0.0, 0.0), 2.0, 2.0, 2.0, f)
        return
    if req > 0 and nav.status(req) == 1:
        var p := nav.point3(req, 1)
        if nav.count(req) == 2 and p.status == 0:
            print(\"GAME_PATH_OK\")
        nav.release(req)
        req = 0
        done += 1
    if nreq > 0 and nav.status(nreq) == 1:
        var np := nav.point3(nreq, 0)
        if nav.count(nreq) == 1 and np.status == 0:
            print(\"GAME_NEAR_OK\")
        nav.release(nreq)
        nreq = 0
        done += 1
",
    )
    .expect("load script");
    e.run_frames(10, DT);

    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "GAME_PATH_OK").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "GAME_NEAR_OK").is_empty(), "logs: {:?}", logs(&e));
    let _ = NavExtent::uniform(1.0);
}

#[test]
fn docs_navigation_buke_example_compiles_and_runs() {
    let doc_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/NAVIGATION.md");
    let text = fs::read_to_string(&doc_path).expect("read docs/NAVIGATION.md");
    let marker = "```buke";
    let start = text.find(marker).expect("docs/NAVIGATION.md must contain a ```buke example block");
    let after_fence = &text[start + marker.len()..];
    let body_start = after_fence.find('\n').expect("newline after fence") + 1;
    let body = &after_fence[body_start..];
    let end = body.find("```").expect("closing fence for buke block");
    let code = &body[..end];

    let mut e = engine();
    e.load_buke("doc_example", code).expect("compile docs/NAVIGATION.md Buke example");
    e.run_frames(15, DT);

    assert!(errors(&e).is_empty(), "doc example errors: {:?}", errors(&e));
    assert!(!infos(&e, "ACTION kind=1 link=42 tag=7").is_empty(), "logs: {:?}", logs(&e));
    assert!(!infos(&e, "PATH_OK").is_empty(), "logs: {:?}", logs(&e));
}

#[test]
fn buke_reads_platformer_velocity_ticks_support_id_and_takeoff_interval() {
    use efeengine_navigation::{
        BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, PlatformBakeConfig, PlatformInput, PlatformProfile,
        PlatformSolid, PlatformSurfaceInput,
    };
    let mut e = engine();
    let mut profile = PlatformProfile::default_meters();
    profile.allow_drop_through = true;
    let cfg = BakeConfig::platformer(PlatformBakeConfig { profile, ..PlatformBakeConfig::default() });
    let input = PlatformInput {
        surfaces: vec![
            PlatformSurfaceInput::solid(Vec2::new(-4.0, 0.0), Vec2::new(4.0, 0.0), 0, 1),
            PlatformSurfaceInput::one_way(Vec2::new(-2.0, 1.5), Vec2::new(2.0, 1.5), 0, 42),
        ],
        solids: vec![PlatformSolid::rect(-4.0, -1.0, 4.0, 0.0, 0, 1)],
        ..Default::default()
    };
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(m) = job.step(BakeBudget::unlimited()).expect("step") {
            break m;
        }
    };
    {
        let nav = e.resources_mut().get_mut::<Navigation>().unwrap();
        nav.insert_map("plat", baked.mesh).unwrap();
        nav.register_filter("all", NavFilter::all()).unwrap();
    }
    let files = buke_mod(
        "plat_read",
        &["nav"],
        r#"
import nav
var req := 0
var done := false
func frame(dt: float):
    if req == 0:
        var m := nav.map("plat")
        var flt := nav.filter("all")
        req = nav.path2(m, Vec2(0.0, 1.5), Vec2(0.0, 0.0), flt, false)
        return
    if not done and nav.status(req) == 1:
        var act := nav.action2(req, 0)
        if act.status == 0 and act.kind == 3 and act.support_id == 42 and act.has_velocity == 1 and act.duration_ticks > 0:
            print(f"DROP_OK sup={act.support_id} ticks={act.duration_ticks} vy={act.velocity.y}")
        nav.release(req)
        done = true
"#,
    );
    e.load_input(LoadInput::Folder { label: "plat_mod", files: &files, assets: &[] }).expect("load mod");
    e.run_frames(12, DT);
    assert!(errors(&e).is_empty(), "errors: {:?}", errors(&e));
    assert!(!infos(&e, "DROP_OK sup=42").is_empty(), "logs: {:?}", logs(&e));
}
