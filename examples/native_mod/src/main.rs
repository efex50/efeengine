//! Minimal host example opting into in-process native mods via `NativeHostPlugin`.
//!
//! Run after building and packing `fastmath.efmod` (see `examples/native_mod/README.md`):
//! `cargo run -p native_mod -- <path/to/fastmath.efmod>`

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use efe_native_host::{NativeHost, NativeHostPlugin};
    use efeengine_core::efemod::{ReadLimits, inspect_mod};
    use efeengine_core::mods::{ApprovalPolicy, ConsentDecision, Grant, NativeMode, PresetPolicy, approve_mod};
    use efeengine_core::prelude::{Engine, EngineConfig};

    let Some(pkg_path) = std::env::args_os().nth(1) else {
        eprintln!("usage: native_mod <path/to/fastmath.efmod>");
        std::process::exit(2);
    };

    let pkg_bytes = std::fs::read(&pkg_path).expect("read fastmath.efmod");
    let inspection = inspect_mod(&pkg_bytes, &ReadLimits::HARD).expect("inspect fastmath.efmod");
    let target = efe_native_host::host_target().expect("unsupported native platform");

    println!(
        "WARNING: Approving native mod `{}` {} ({target}). \
         It will run in-process and get the same access to the computer as the game.",
        inspection.manifest.id, inspection.manifest.version
    );

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("create headless engine");
    // Visible opt-in: a game that omits this line links no dynamic loader and refuses format 3 mods.
    engine.add_plugin(NativeHostPlugin::new()).expect("install NativeHostPlugin");

    // Explicit content-bound approval: changed package or library bytes require a new decision.
    let consent = approve_mod(
        &inspection,
        ConsentDecision {
            game_id: engine.scripting().registry().game().to_string(),
            grant: Grant::default(),
            native_mode: NativeMode::InProcess,
            native_target: Some(target.to_string()),
            dependencies: Vec::new(),
            user_provided: false,
        },
    )
    .expect("build BoundConsent");

    // Loaded by path, so that a library kept beside the package is found. The approval covers the
    // bytes inspected above: a package or library changed since then is refused.
    engine.set_mod_policy(ApprovalPolicy::new(PresetPolicy::restricted()).with_approval(consent));
    let mod_id = match engine.load(&pkg_path) {
        Ok(loaded) => loaded.id(),
        Err(err) => {
            eprintln!("could not load the mod: {err}");
            std::process::exit(1);
        }
    };
    assert!(engine.scripting().external_provider_loaded(mod_id));

    let buke_src = r#"
from engine import log
from fastmath import Vec3, dot, add_i32

var done: int = 0

func frame(dt: float):
    if done == 0:
        done = 1
        var a := Vec3(1.0, 2.0, 3.0)
        var b := Vec3(4.0, 5.0, 6.0)
        var d: float = dot(a, b)
        var s: int = add_i32(19, 23)
        log.info(f"fastmath dot={d} add={s}")
"#;
    engine.load_buke("caller", buke_src).expect("load Büke caller");
    engine.run_frames(1, 1.0 / 60.0);

    for line in engine.scripting().log_lines() {
        println!("{}", line.text);
    }
    if let Some(host) = engine.resources().get::<NativeHost>() {
        let stats = host.stats();
        println!("mapped images: {} ({} bytes)", stats.count, stats.total_bytes);
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    panic!("native_mod is a desktop-only example; native dynamic loading is absent on wasm32");
}
