use super::*;
use crate::asm::MemSource;
use efemod::manifest::ShaderPermissions;
use efemod::{Side, SystemDecl, SystemKind};
use efevm::api::json::Value;

const TOML: &str = "[mod]\nid = \"demo\"\nversion = \"1.0.0\"\n";
const MAIN: &str = "export fn main() {\n    ret\n}\n";

fn folder() -> MemSource {
    MemSource::new().with("mod.toml", TOML).with("src/main.efa", MAIN)
}

#[test]
fn builds_a_mem_folder() {
    let src = folder().with_bytes("assets/a/b.bin", &[0, 255, 7]);
    let b = build_mod(&src, None, &["a/b.bin".to_string()], &BuildLimits::default()).unwrap();
    assert_eq!(b.manifest.id, "demo");
    assert_eq!(b.assets["a/b.bin"], vec![0, 255, 7]);
}

#[test]
fn too_many_files() {
    let src = folder().with_bytes("assets/x", b"1").with_bytes("assets/y", b"2");
    let l = BuildLimits { max_files: 3, ..BuildLimits::default() };
    let e = build_mod(&src, None, &["x".into(), "y".into()], &l).unwrap_err();
    assert!(e.contains("too many files"), "{e}");
}

#[test]
fn too_many_bytes() {
    let src = folder().with_bytes("assets/x", &[0; 100]);
    let l = BuildLimits { max_total_bytes: 50, ..BuildLimits::default() };
    let e = build_mod(&src, None, &["x".into()], &l).unwrap_err();
    assert!(e.contains("too many bytes"), "{e}");
}

#[test]
fn use_chain_too_deep() {
    let mut src = folder().with("src/main.efa", &format!("use \"f0.efa\"\n{MAIN}"));
    for k in 0..10 {
        src = src.with(&format!("src/f{k}.efa"), &format!("use \"f{}.efa\"\n", k + 1));
    }
    src = src.with("src/f10.efa", "");
    let l = BuildLimits { max_use_depth: 5, ..BuildLimits::default() };
    let e = build_mod(&src, None, &[], &l).unwrap_err();
    assert!(e.contains("deeper than the limit"), "{e}");
    build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
}

#[test]
fn nesting_too_deep_is_an_error() {
    let src = folder().with("src/main.efa", &"{".repeat(100_000));
    let e = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
    assert!(e.contains("nesting is deeper"), "{e}");
    let src = folder().with("src/main.efa", &format!("{}{}", "(".repeat(100_000), ")".repeat(100_000)));
    assert!(build_mod(&src, None, &[], &BuildLimits::default()).is_err());
}

#[test]
fn reserved_asset_names() {
    for name in ["manifest.json", "module.efvm", "engine/x"] {
        let src = folder().with_bytes(&format!("assets/{name}"), b"x");
        let e = build_mod(&src, None, &[name.to_string()], &BuildLimits::default()).unwrap_err();
        assert!(e.contains("reserved"), "{name}: {e}");
    }
}

#[test]
fn meta_table_converts_to_json() {
    let text = format!(
        "{TOML}[meta]\nname = \"x\\ty\"\ncount = 3\nratio = 1.0\nbig = -2.5e10\nflag = true\n\
         when = 1979-05-27T07:32:00Z\nlist = [1, [\"a\"], {{ k = false }}]\n\
         [meta.nested]\ndeep = {{ x = 0.5 }}\n"
    );
    let mt = read_mod_toml(&text).unwrap();
    let meta = mt.manifest.meta.clone().expect("meta");
    assert_eq!(meta.get("name"), Some(&Value::Str("x\ty".into())));
    assert_eq!(meta.get("count"), Some(&Value::Num("3".into())));
    assert_eq!(meta.get("ratio"), Some(&Value::Num("1.0".into())));
    assert_eq!(meta.get("big"), Some(&Value::Num("-25000000000.0".into())));
    assert_eq!(meta.get("flag"), Some(&Value::Bool(true)));
    assert_eq!(meta.get("when"), Some(&Value::Str("1979-05-27T07:32:00Z".into())));
    assert_eq!(
        meta.get("list"),
        Some(&Value::Arr(vec![
            Value::Num("1".into()),
            Value::Arr(vec![Value::Str("a".into())]),
            Value::Obj(vec![("k".into(), Value::Bool(false))]),
        ]))
    );
    let nested = meta.get("nested").expect("nested");
    assert_eq!(nested.get("deep").and_then(|d| d.get("x")), Some(&Value::Num("0.5".into())));
    // The converted value is valid JSON text that parses back to itself.
    let m = &mt.manifest;
    assert_eq!(efemod::Manifest::from_json(&m.to_json()).unwrap().meta, m.meta);
    assert!(read_mod_toml(TOML).unwrap().manifest.meta.is_none());
}

#[test]
fn meta_nan_and_infinity_are_refused() {
    for v in ["nan", "inf", "-inf"] {
        let e = read_mod_toml(&format!("{TOML}[meta]\nx = {v}\n")).unwrap_err();
        assert!(e.contains("`meta.x`") && e.contains("finite"), "{v}: {e}");
    }
    let e = read_mod_toml(&format!("{TOML}[meta]\na = {{ b = [nan] }}\n")).unwrap_err();
    assert!(e.contains("`meta.a.b[0]`"), "{e}");
}

#[test]
fn meta_must_be_a_table() {
    let e = read_mod_toml(&format!("meta = 3\n{TOML}")).unwrap_err();
    assert!(e.contains("`meta` must be a table"), "{e}");
}

#[test]
fn build_api_must_stay_inside() {
    let src = folder().with("mod.toml", &format!("{TOML}[build]\napi = [\"../x.efapi\"]\n"));
    let e = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
    assert!(e.contains("inside the mod folder"), "{e}");
    let src = folder().with("mod.toml", &format!("{TOML}[build]\napi = [\"ok.efapi\"]\n"));
    build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
}

#[test]
fn a_file_read_twice_is_counted_once() {
    let src = MemSource::new().with("a.efa", "xx");
    let l = BuildLimits { max_files: 1, max_total_bytes: 2, ..BuildLimits::default() };
    let ls = LimitedSource::new(&src, &l);
    ls.read("a.efa").unwrap();
    ls.read("a.efa").unwrap();
    ls.read_bytes("a.efa").unwrap();
}

/// Mutated and adversarial sources must be errors, never panics (untrusted input).
#[test]
fn mutated_sources_never_panic() {
    let base = "use \"lib.efa\" as l\nconst K = 3\nstruct S { x: i32, y: f32[2] }\nexport fn main(a: i64) -> i64 {\n    reg x\n    i64.add x, a, l.LIMIT\n  top:\n    br_if x, top\n    call_indirect (i64) -> i64, x, (a)\n    ret x\n}\ndata d = \"hi\", 1, 2\n";
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let junk = [
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "\"",
        "'",
        "\n",
        ",",
        "->",
        "use ",
        "\\",
        "\u{0}",
        "\u{1F600}",
        "-",
        "9999999999999999999999",
        "0x",
        "&",
        ".",
        ":",
        "pub ",
    ];
    let limits = BuildLimits { max_nesting: 16, max_use_depth: 4, ..BuildLimits::default() };
    for _ in 0..1500 {
        let mut b: Vec<char> = base.chars().collect();
        for _ in 0..(1 + next() % 6) {
            let i = (next() as usize) % (b.len() + 1);
            match next() % 3 {
                0 if i < b.len() => {
                    b.remove(i);
                }
                1 => {
                    for c in junk[(next() as usize) % junk.len()].chars().rev() {
                        b.insert(i, c);
                    }
                }
                _ if i < b.len() => b[i] = junk[(next() as usize) % junk.len()].chars().next().unwrap(),
                _ => {}
            }
        }
        let text: String = b.into_iter().collect();
        let src = MemSource::new().with("mod.toml", TOML).with("src/main.efa", &text).with("src/lib.efa", "pub const LIMIT = 1\n");
        let _ = build_mod(&src, None, &[], &limits);
    }
    for n in [10usize, 1000, 100_000] {
        let deep = format!("export fn main() {{\n    nop {}1{}\n    ret\n}}\n", "(".repeat(n), ")".repeat(n));
        let src = folder().with("src/main.efa", &deep);
        assert!(build_mod(&src, None, &[], &BuildLimits::default()).is_err() || n <= 128);
        let types = format!("export fn main() {{\n    nop {}\n}}\n", "[".repeat(n));
        let src = folder().with("src/main.efa", &types);
        let _ = build_mod(&src, None, &[], &BuildLimits::default());
    }
}

#[test]
fn mod_toml_parses_wasm_scratch_provides_and_events() {
    let toml = r#"
[mod]
id = "wmod"
version = "1.0.0"

[build]
wasm = "mod.wasm"
scratch = 256

[[provide]]
name = "add_one"
doc = "Add one to `x`."
params = ["x: i32"]
results = ["i32"]

[[provide]]
name = "greet"
export = "custom_greet"
doc = "Greet `who`."
params = ["who: str"]
results = ["ok: bool"]

[[provide_event]]
name = "ping"
payload = "PingData"
doc = "Ping event."

[[provide_event]]
name = "empty"
doc = "No payload."
"#;
    let mt = read_mod_toml(toml).unwrap();
    assert!(mt.build.is_wasm());
    assert_eq!(mt.build.wasm_path(), Some("mod.wasm"));
    assert_eq!(mt.build.entry, "mod.wasm");
    assert_eq!(mt.build.scratch, Some(256));
    assert_eq!(mt.provides.len(), 2);
    assert_eq!(mt.provides[0].name, "add_one");
    assert_eq!(mt.provides[0].export, "efe_provide_add_one");
    assert_eq!(mt.provides[0].params, vec![efevm::api::Param::new("x", efevm::api::ApiType::I32)]);
    assert_eq!(mt.provides[0].results, vec![efevm::api::Param::new("result", efevm::api::ApiType::I32)]);
    assert_eq!(mt.provides[1].export, "custom_greet");
    assert_eq!(mt.provides[1].results, vec![efevm::api::Param::new("ok", efevm::api::ApiType::Bool)]);
    assert_eq!(mt.events.len(), 2);
    assert_eq!(mt.events[0].payload.as_deref(), Some("PingData"));
    assert_eq!(mt.events[1].payload, None);
}

#[test]
fn mod_toml_rejects_bad_wasm_and_provide_fields() {
    let e = read_mod_toml(&format!("{TOML}[build]\nentry = \"a.efa\"\nwasm = \"a.wasm\"\n")).unwrap_err();
    assert!(e.contains("cannot specify both"), "{e}");

    let e = read_mod_toml(&format!("{TOML}[[provide]]\nname = \"x\"\ndoc = \"d\"\nunknown = 1\n")).unwrap_err();
    assert!(e.contains("unknown"), "{e}");

    let e = read_mod_toml(&format!("{TOML}[[provide]]\nname = \"x\"\ndoc = \"d\"\nparams = [\"bad\"]\n")).unwrap_err();
    assert!(e.contains("name: type"), "{e}");

    let e = read_mod_toml(&format!("{TOML}[[provide]]\nname = \"x\"\ndoc = \"d\"\nparams = [\"a: nope\"]\n")).unwrap_err();
    assert!(e.contains("unknown API type"), "{e}");

    let e = read_mod_toml(&format!("{TOML}[[provide_event]]\nname = \"x\"\ndoc = \"d\"\nextra = 1\n")).unwrap_err();
    assert!(e.contains("extra"), "{e}");

    let src = MemSource::new().with("mod.toml", &format!("{TOML}[build]\nwasm = \"../bad.wasm\"\n"));
    let e = prepare_mod(&src, &BuildLimits::default()).unwrap_err();
    assert!(e.contains("inside the mod folder"), "{e}");
}

#[test]
fn buke_entry_is_detected_and_prepared_without_assembling() {
    assert!(!BuildToml::default().is_buke());
    let src =
        MemSource::new().with("mod.toml", &format!("{TOML}[build]\nentry = \"src/main.buke\"\n")).with("src/main.buke", "fn main() {}\n");
    let p = prepare_mod(&src, &BuildLimits::default()).unwrap();
    assert!(p.build.is_buke() && !p.build.is_wasm());
    assert_eq!(p.entry, "src/main.buke");
    // build_mod never assembles it as .efa: without the `buke` feature it says so, with it
    // the Buke compiler rejects this text.
    let e = build_mod(&src, None, &[], &BuildLimits::default()).unwrap_err();
    let want = if cfg!(feature = "buke") { "error:" } else { "Buke" };
    assert!(e.contains(want), "{e}");
    // other entries are not Buke
    let efa = MemSource::new().with("mod.toml", TOML);
    assert!(!prepare_mod(&efa, &BuildLimits::default()).unwrap().build.is_buke());
    let w = read_mod_toml(&format!("{TOML}[build]\nwasm = \"a.wasm\"\n")).unwrap();
    assert!(!w.build.is_buke());
    // path escapes are still refused for a buke entry
    let bad = MemSource::new().with("mod.toml", &format!("{TOML}[build]\nentry = \"../x.buke\"\n"));
    assert!(prepare_mod(&bad, &BuildLimits::default()).is_err());
}

#[cfg(feature = "wasm")]
#[test]
fn build_mod_translates_wasm_with_fallback() {
    // Minimal valid wasm: memory(1), immutable i32 global efe_scratch=1024, fn efe_provide_dbl(i32)->i32.
    let mut wasm = Vec::new();
    wasm.extend_from_slice(b"\0asm\x01\0\0\0");
    wasm.extend_from_slice(&[1, 6, 1, 0x60, 1, 0x7f, 1, 0x7f]); // type 0: (i32) -> i32
    wasm.extend_from_slice(&[3, 2, 1, 0]); // func 0: type 0
    wasm.extend_from_slice(&[5, 3, 1, 0, 1]); // memory: min 1
    wasm.extend_from_slice(&[6, 7, 1, 0x7f, 0, 0x41, 0x80, 0x08, 0x0b]); // global 0: i32 = 1024
    let ex0 = b"\x0fefe_provide_dbl\x00\x00";
    let ex1 = b"\x0befe_scratch\x03\x00";
    wasm.push(7);
    wasm.push((1 + ex0.len() + ex1.len()) as u8);
    wasm.push(2);
    wasm.extend_from_slice(ex0);
    wasm.extend_from_slice(ex1);
    wasm.extend_from_slice(&[10, 9, 1, 7, 0, 0x20, 0, 0x20, 0, 0x6a, 0x0b]);

    let toml = r#"[mod]
id = "wmod"
version = "1.0.0"

[build]
wasm = "mod.wasm"
scratch = 256

[[provide]]
name = "dbl"
doc = "Double `x`."
params = ["x: i32"]
results = ["r: i32"]
"#;
    let src = MemSource::new().with("mod.toml", toml).with_bytes("mod.wasm", &wasm).with_bytes("assets/hi.txt", b"hello");
    let built = build_mod(&src, None, &["hi.txt".to_string()], &BuildLimits::default()).unwrap();
    let iface = built.module.data().interface.as_ref().expect("section 13");
    assert_eq!(iface.scratch, Some((1024, 256)));
    assert_eq!(iface.provides.len(), 1);
    assert_eq!(iface.provides[0].name, "dbl");
    assert_eq!(built.assets["hi.txt"], b"hello");
}

#[cfg(feature = "buke")]
#[test]
fn buke_components_merge_into_the_manifest() {
    let toml = format!(
        "{TOML}[build]\nentry = \"main.buke\"\n\n[[meta.component]]\nname = \"Old\"\nfields = [{{ name = \"x\", type = \"f32\" }}]\n"
    );
    let build = |src: &str| {
        let files = MemSource::new().with("mod.toml", &toml).with("main.buke", src);
        build_mod(&files, None, &[], &BuildLimits::default())
    };
    let built = build("@component\nclass New:\n    n: i32\n").unwrap();
    assert!(built.roots.is_some());
    let comps = efemod::components::parse_components_raw(&built.manifest.id, built.manifest.meta.as_ref()).unwrap();
    let names: Vec<&str> = comps.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Old", "New"]);
    let e = build("@component\nclass Old:\n    n: i32\n").unwrap_err();
    assert!(e.contains("`Old` is declared twice"), "{e}");
}

#[test]
fn mod_toml_parses_and_validates_shader_permissions() {
    let mt = read_mod_toml(&format!("{TOML}[permissions.shader]\nfragment = true\ncompute = false\n")).unwrap();
    assert_eq!(
        mt.manifest.permissions.shader,
        ShaderPermissions { vertex: false, fragment: true, compute: false, loops: false, textures: false }
    );
    assert!(!mt.manifest.to_json().contains("\"loops\""));
    assert!(!mt.manifest.to_json().contains("\"textures\""));
    let mt_loops = read_mod_toml(&format!("{TOML}[permissions.shader]\nloops = true\n")).unwrap();
    assert_eq!(mt_loops.manifest.permissions.shader, ShaderPermissions { loops: true, ..ShaderPermissions::default() });
    assert!(mt_loops.manifest.to_json().contains("\"shader\": { \"loops\": true }"));
    let mt_tex = read_mod_toml(&format!("{TOML}[permissions.shader]\ntextures = true\n")).unwrap();
    assert_eq!(mt_tex.manifest.permissions.shader, ShaderPermissions { textures: true, ..ShaderPermissions::default() });
    assert!(mt_tex.manifest.to_json().contains("\"shader\": { \"textures\": true }"));
    let mt_all = read_mod_toml(&format!(
        "{TOML}[permissions.shader]\nvertex = true\nfragment = true\ncompute = true\nloops = true\ntextures = true\n"
    ))
    .unwrap();
    assert_eq!(
        mt_all.manifest.permissions.shader,
        ShaderPermissions { vertex: true, fragment: true, compute: true, loops: true, textures: true }
    );
    let mt_empty = read_mod_toml(&format!("{TOML}[permissions.shader]\n")).unwrap();
    assert_eq!(mt_empty.manifest.permissions.shader, ShaderPermissions::default());
    assert!(!mt_empty.manifest.to_json().contains("\"shader\""));

    let e = read_mod_toml(&format!("{TOML}[permissions]\nshader = true\n")).unwrap_err();
    assert!(e.contains("must be a table"), "{e}");
    let e = read_mod_toml(&format!("{TOML}[permissions.shader]\ngeometry = true\n")).unwrap_err();
    assert!(e.contains("unknown key `geometry`") && e.contains("permissions.shader"), "{e}");
    let e = read_mod_toml(&format!("{TOML}[permissions.shader]\nfragment = \"yes\"\n")).unwrap_err();
    assert!(e.contains("`fragment`") && e.contains("must be a boolean"), "{e}");
    let e = read_mod_toml(&format!("{TOML}[permissions.shader]\nloops = \"yes\"\n")).unwrap_err();
    assert!(e.contains("`loops`") && e.contains("must be a boolean"), "{e}");
    let e = read_mod_toml(&format!("{TOML}[permissions.shader]\ntextures = \"yes\"\n")).unwrap_err();
    assert!(e.contains("`textures`") && e.contains("must be a boolean"), "{e}");
}

#[test]
fn mod_toml_parses_systems_in_order() {
    let toml = format!(
        "{TOML}\
[[system]]
export = \"score_tick\"
kind = \"frame\"
side = \"Server\"

[[system]]
export = \"update_hud\"
kind = \"frame\"
side = \"Client\"

[[system]]
export = \"update_clock\"
kind = \"frame\"
side = \"Hybrid\"

[[system]]
export = \"follow_camera\"
kind = \"entity\"
side = \"Client\"
"
    );
    let mt = read_mod_toml(&toml).unwrap();
    assert_eq!(mt.manifest.format_version(), 2);
    assert_eq!(
        mt.manifest.systems,
        vec![
            SystemDecl { export: "score_tick".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "update_hud".into(), kind: SystemKind::Frame, side: Side::Client },
            SystemDecl { export: "update_clock".into(), kind: SystemKind::Frame, side: Side::Hybrid },
            SystemDecl { export: "follow_camera".into(), kind: SystemKind::Entity, side: Side::Client },
        ]
    );

    let empty = read_mod_toml(&format!("system = []\n{TOML}")).unwrap();
    assert!(empty.manifest.systems.is_empty());
    assert_eq!(empty.manifest.format_version(), 1);
    assert!(!empty.manifest.to_json().contains("\"systems\""));
}

#[test]
fn mod_toml_rejects_bad_system_entries() {
    let cases = [
        ("[system]\nexport = \"a\"\nkind = \"frame\"\nside = \"Server\"\n", "array of tables", false),
        ("system = [1]\n", "must be a table", true),
        ("[[systems]]\nexport = \"a\"\nkind = \"frame\"\nside = \"Server\"\n", "unknown key or table `systems`", false),
        ("[[system]]\nexport = \"a\"\nkind = \"frame\"\nside = \"Server\"\nextra = 1\n", "unknown key `extra`", false),
        ("[[system]]\nkind = \"frame\"\nside = \"Server\"\n", "needs `export`", false),
        ("[[system]]\nexport = \"\"\nkind = \"frame\"\nside = \"Server\"\n", "cannot be empty", false),
        ("[[system]]\nexport = 1\nkind = \"frame\"\nside = \"Server\"\n", "`export` in [system[0]] must be a string", false),
        ("[[system]]\nexport = \"a\"\nside = \"Server\"\n", "needs `kind`", false),
        ("[[system]]\nexport = \"a\"\nkind = \"startup\"\nside = \"Server\"\n", "`kind` must be `frame` or `entity`", false),
        ("[[system]]\nexport = \"a\"\nkind = \"frame\"\n", "needs `side`", false),
        ("[[system]]\nexport = \"a\"\nkind = \"frame\"\nside = \"server\"\n", "`side` must be `Server`, `Client`, or `Hybrid`", false),
    ];
    for (body, needle, top_level) in cases {
        let text = if top_level { format!("{body}{TOML}") } else { format!("{TOML}{body}") };
        let err = read_mod_toml(&text).unwrap_err();
        assert!(err.contains(needle), "body={body:?}, expected `{needle}` in `{err}`");
    }
}

#[test]
fn efa_build_mod_validates_systems_and_preserves_untagged_format_1() {
    let efa_src = "\
export fn score_tick(dt: f32) {
    ret
}
export fn update_hud(dt: f32) {
    ret
}
export fn follow_camera(entity: i64, dt: f32, state: i64) -> i64 {
    ret state
}
export fn bad_sig(x: i32) {
    ret
}
";
    let untagged = MemSource::new().with("mod.toml", TOML).with("src/main.efa", efa_src);
    let b1 = build_mod(&untagged, None, &[], &BuildLimits::default()).unwrap();
    assert!(b1.manifest.systems.is_empty());
    assert_eq!(b1.manifest.format_version(), 1);
    let j1 = b1.manifest.to_json();
    assert!(j1.contains("\"format_version\": 1"), "{j1}");
    assert!(!j1.contains("\"systems\""), "{j1}");

    let toml_v2 = format!(
        "{TOML}\
[[system]]
export = \"score_tick\"
kind = \"frame\"
side = \"Server\"

[[system]]
export = \"update_hud\"
kind = \"frame\"
side = \"Client\"

[[system]]
export = \"follow_camera\"
kind = \"entity\"
side = \"Client\"
"
    );
    let tagged = MemSource::new().with("mod.toml", &toml_v2).with("src/main.efa", efa_src);
    let b2 = build_mod(&tagged, None, &[], &BuildLimits::default()).unwrap();
    assert_eq!(b2.manifest.format_version(), 2);
    assert_eq!(
        b2.manifest.systems,
        vec![
            SystemDecl { export: "score_tick".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "update_hud".into(), kind: SystemKind::Frame, side: Side::Client },
            SystemDecl { export: "follow_camera".into(), kind: SystemKind::Entity, side: Side::Client },
        ]
    );
    assert_eq!(b2.module.encode(), b1.module.encode());

    // Wrong signature and missing export fail build_mod.
    let bad_sig = format!("{TOML}[[system]]\nexport = \"bad_sig\"\nkind = \"frame\"\nside = \"Server\"\n");
    let e = build_mod(&MemSource::new().with("mod.toml", &bad_sig).with("src/main.efa", efa_src), None, &[], &BuildLimits::default())
        .unwrap_err();
    assert!(e.contains("bad_sig") && e.contains("(f32) -> ()"), "{e}");

    let missing = format!("{TOML}[[system]]\nexport = \"nope\"\nkind = \"frame\"\nside = \"Client\"\n");
    let e = build_mod(&MemSource::new().with("mod.toml", &missing).with("src/main.efa", efa_src), None, &[], &BuildLimits::default())
        .unwrap_err();
    assert!(e.contains("nope") && e.contains("not exported"), "{e}");

    // Duplicate export and reserved `init` fail manifest validation during prepare_mod.
    let dup = format!(
        "{TOML}[[system]]\nexport = \"score_tick\"\nkind = \"frame\"\nside = \"Server\"\n\
         [[system]]\nexport = \"score_tick\"\nkind = \"frame\"\nside = \"Client\"\n"
    );
    let e =
        build_mod(&MemSource::new().with("mod.toml", &dup).with("src/main.efa", efa_src), None, &[], &BuildLimits::default()).unwrap_err();
    assert!(e.contains("score_tick") && e.contains("more than once"), "{e}");

    let init_err = format!("{TOML}[[system]]\nexport = \"init\"\nkind = \"frame\"\nside = \"Hybrid\"\n");
    let e = build_mod(&MemSource::new().with("mod.toml", &init_err).with("src/main.efa", efa_src), None, &[], &BuildLimits::default())
        .unwrap_err();
    assert!(e.contains("init") && e.contains("reserved"), "{e}");
}

#[cfg(feature = "wasm")]
#[test]
fn wasm_build_mod_validates_frame_and_entity_systems() {
    // Valid wasm with memory(1), func 0 tick(f32)->(), func 1 mover(i64,f32,i64)->i64.
    let mut wasm = Vec::new();
    wasm.extend_from_slice(b"\0asm\x01\0\0\0");
    wasm.extend_from_slice(&[1, 12, 2, 0x60, 1, 0x7d, 0, 0x60, 3, 0x7e, 0x7d, 0x7e, 1, 0x7e]);
    wasm.extend_from_slice(&[3, 3, 2, 0, 1]);
    wasm.extend_from_slice(&[5, 3, 1, 0, 1]);
    let ex0 = b"\x04tick\x00\x00";
    let ex1 = b"\x05mover\x00\x01";
    wasm.push(7);
    wasm.push((1 + ex0.len() + ex1.len()) as u8);
    wasm.push(2);
    wasm.extend_from_slice(ex0);
    wasm.extend_from_slice(ex1);
    wasm.extend_from_slice(&[10, 9, 2, 2, 0, 0x0b, 4, 0, 0x20, 2, 0x0b]);

    let toml = r#"[mod]
id = "wmod"
version = "1.0.0"

[build]
wasm = "mod.wasm"

[[system]]
export = "tick"
kind = "frame"
side = "Server"

[[system]]
export = "mover"
kind = "entity"
side = "Client"
"#;
    let src = MemSource::new().with("mod.toml", toml).with_bytes("mod.wasm", &wasm);
    let built = build_mod(&src, None, &[], &BuildLimits::default()).unwrap();
    assert_eq!(built.manifest.format_version(), 2);
    assert_eq!(
        built.manifest.systems,
        vec![
            SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "mover".into(), kind: SystemKind::Entity, side: Side::Client },
        ]
    );

    let bad = r#"[mod]
id = "wmod"
version = "1.0.0"

[build]
wasm = "mod.wasm"

[[system]]
export = "tick"
kind = "entity"
side = "Client"
"#;
    let e =
        build_mod(&MemSource::new().with("mod.toml", bad).with_bytes("mod.wasm", &wasm), None, &[], &BuildLimits::default()).unwrap_err();
    assert!(e.contains("tick") && e.contains("(i64, f32, i64) -> i64"), "{e}");
}

#[cfg(feature = "buke")]
#[test]
fn buke_systems_flow_into_manifest_and_reject_mod_toml_collisions() {
    let build = |toml: &str, src: &str| {
        let files = MemSource::new().with("mod.toml", toml).with("src/main.buke", src);
        build_mod(&files, None, &[], &BuildLimits::default())
    };
    let buke_toml = format!("{TOML}[build]\nentry = \"src/main.buke\"\n");

    // Untagged Buke stays format 1.
    let untagged = build(&buke_toml, "func frame(dt: float):\n    pass\n").unwrap();
    assert!(untagged.manifest.systems.is_empty());
    assert_eq!(untagged.manifest.format_version(), 1);

    // Decorated Buke with NO @component still emits format 2 systems in source order.
    let src = "\
@server_system
func update_score(dt: float):
    pass

@client_system
@script
class CameraFollow:
    func update(e: Entity, dt: float):
        pass

@hybrid_system
func update_clock(dt: float):
    pass
";
    let built = build(&buke_toml, src).unwrap();
    assert_eq!(built.manifest.format_version(), 2);
    assert_eq!(
        built.manifest.systems,
        vec![
            SystemDecl { export: "update_score".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "CameraFollow".into(), kind: SystemKind::Entity, side: Side::Client },
            SystemDecl { export: "update_clock".into(), kind: SystemKind::Frame, side: Side::Hybrid },
        ]
    );

    // Buke with both @component and system decorators merges both.
    let both = build(&buke_toml, "@component\nclass Tag:\n    v: i32\n@client_system\nfunc hud(dt: float):\n    pass\n").unwrap();
    let comps = efemod::components::parse_components_raw(&both.manifest.id, both.manifest.meta.as_ref()).unwrap();
    assert_eq!(comps.len(), 1);
    assert_eq!(both.manifest.systems, vec![SystemDecl { export: "hud".into(), kind: SystemKind::Frame, side: Side::Client }]);

    // Contradicting mod.toml declaration names both the .buke file and mod.toml.
    let conflict_toml = format!("{buke_toml}[[system]]\nexport = \"update_score\"\nkind = \"frame\"\nside = \"Client\"\n");
    let e = build(&conflict_toml, src).unwrap_err();
    assert!(e.contains("update_score") && e.contains("src/main.buke") && e.contains("mod.toml"), "{e}");
    assert!(e.contains("conflicting") && e.contains("@server_system") && e.contains("Client"), "{e}");

    // Matching mod.toml declaration for the same export is also an error naming both places.
    let dup_toml = format!("{buke_toml}[[system]]\nexport = \"update_score\"\nkind = \"frame\"\nside = \"Server\"\n");
    let e = build(&dup_toml, src).unwrap_err();
    assert!(e.contains("update_score") && e.contains("src/main.buke") && e.contains("mod.toml"), "{e}");
    assert!(e.contains("declared twice") && e.contains("@server_system") && e.contains("[[system]]"), "{e}");

    // Non-overlapping mod.toml declaration on untagged `frame` merges with decorated exports.
    let frame_toml = format!("{buke_toml}[[system]]\nexport = \"frame\"\nkind = \"frame\"\nside = \"Client\"\n");
    let merged = build(&frame_toml, "func frame(dt: float):\n    pass\n@server_system\nfunc tick(dt: float):\n    pass\n").unwrap();
    assert_eq!(
        merged.manifest.systems,
        vec![
            SystemDecl { export: "frame".into(), kind: SystemKind::Frame, side: Side::Client },
            SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server },
        ]
    );

    // Non-overlapping mod.toml declaration on an undecorated helper fails module validation.
    let helper_toml = format!("{buke_toml}[[system]]\nexport = \"helper\"\nkind = \"frame\"\nside = \"Server\"\n");
    let e = build(&helper_toml, "func helper(dt: float):\n    pass\n").unwrap_err();
    assert!(e.contains("helper") && e.contains("not exported"), "{e}");
}
