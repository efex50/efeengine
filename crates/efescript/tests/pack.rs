//! `efescript pack`, `inspect`, `api-export` and `--api x.efmod` (e8-design.md sections 8, 10).

use std::path::PathBuf;
use std::process::{Command, Output};

use efemod::{Package, ReadLimits};
use efescript::pack::{self, pack_dir, read_mod_toml};
use efevm::api::ApiIndex;

const BIN: &str = env!("CARGO_BIN_EXE_efescript");

fn efescript(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().expect("spawn efescript")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A unique directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("efescript-pack-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Scratch(dir)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let p = self.0.join(name);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).expect("dirs");
        }
        std::fs::write(&p, text).expect("write temp file");
        p
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn s(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const BAG_TOML: &str = r#"[mod]
id = "bag"
version = "1.2.0"
name = "Bag"
description = "Items in a bag."
authors = ["Efe"]
license = "MIT"
"#;

const BAG_MAIN: &str = r#"use "items.efa"
provide give(item: str, count: i32) -> (status: i32) = items.add,
    "Add `count` of `item` to the bag; 0 ok, 1 bag full."

export fn main() {
    ret
}
"#;

const BAG_ITEMS: &str = r#"pub fn add(name: i64, len: i64, count: i32) -> i32 {
    ret 0
}
"#;

/// The mod folder `bag/` below `s`.
fn bag(s: &Scratch) -> PathBuf {
    s.write("bag/mod.toml", BAG_TOML);
    s.write("bag/src/main.efa", BAG_MAIN);
    s.write("bag/src/items.efa", BAG_ITEMS);
    s.write("bag/assets/data/items.json", "{\"sword\": 1}");
    s.path("bag")
}

const SHOP_TOML: &str = r#"[mod]
id = "shop"
version = "0.1.0"

[dependencies]
bag = "^1.2"
"#;

const SHOP_MAIN: &str = r#"import bag.give

export fn main() {
    call bag.give(hello, hello.len, 3)
    ret
}

hello db "sword"
"#;

fn read_pkg(bytes: &[u8]) -> Package {
    Package::read(bytes, &ReadLimits::default()).expect("package reads")
}

#[test]
fn packs_a_mod_folder() {
    let s = Scratch::new("basic");
    let dir = bag(&s);
    let p = pack_dir(&dir, &[]).expect("pack");
    assert_eq!(p.file_name, "bag-1.2.0.efmod");
    let pkg = read_pkg(&p.bytes);
    assert_eq!(pkg.manifest.id, "bag");
    assert_eq!(pkg.manifest.version.to_string(), "1.2.0");
    assert_eq!(pkg.manifest.name.as_deref(), Some("Bag"));
    assert_eq!(pkg.manifest.authors, vec!["Efe".to_string()]);
    let iface = pkg.module.data().interface.as_ref().expect("section 13");
    assert_eq!(iface.provides.len(), 1);
    assert_eq!(iface.provides[0].name, "give");
    assert_eq!(pkg.asset("data/items.json"), Some(&b"{\"sword\": 1}"[..]));
    assert!(pkg.ignored.is_empty());
    // The package's index exposes the provide under the mod id.
    let ix = pkg.index();
    assert_eq!(ix.functions[0].qualified(), "bag.give");
    assert_eq!(ix.functions[0].owner, "bag");
}

#[test]
fn packing_twice_is_byte_identical() {
    let s = Scratch::new("twice");
    let dir = bag(&s);
    s.write("bag/assets/a.txt", "a");
    s.write("bag/assets/z/b.txt", "b");
    let a = pack_dir(&dir, &[]).unwrap();
    let b = pack_dir(&dir, &[]).unwrap();
    assert_eq!(a.bytes, b.bytes);
}

#[test]
fn mod_toml_rejects_unknown_keys_and_tables() {
    let e = read_mod_toml("[mod]\nid = \"a\"\nversion = \"1.0.0\"\nauthor = \"x\"\n").unwrap_err();
    assert!(e.contains("author"), "{e}");
    let e = read_mod_toml("[mod]\nid = \"a\"\nversion = \"1.0.0\"\n[extras]\nx = 1\n").unwrap_err();
    assert!(e.contains("extras"), "{e}");
    let e = read_mod_toml("[mod]\nid = \"a\"\nversion = \"1.0.0\"\n[build]\nentri = \"x\"\n").unwrap_err();
    assert!(e.contains("entri"), "{e}");
    let e = read_mod_toml("[mod]\nid = \"a\"\nversion = \"1.0.0\"\n[permissions]\nbudgets = 1\n").unwrap_err();
    assert!(e.contains("budgets"), "{e}");

    // Through pack_dir too.
    let s = Scratch::new("unknown");
    s.write("m/mod.toml", "[mod]\nid = \"m\"\nversion = \"1.0.0\"\ncolour = \"red\"\n");
    s.write("m/src/main.efa", "export fn main() {\n    ret\n}\n");
    let e = pack_dir(&s.path("m"), &[]).unwrap_err();
    assert!(e.contains("colour"), "{e}");
}

#[test]
fn undeclared_import_is_rejected() {
    let s = Scratch::new("undeclared");
    s.write("m/mod.toml", "[mod]\nid = \"m\"\nversion = \"1.0.0\"\n");
    s.write("m/src/main.efa", "import engine.log.info(i64, i64)\nexport fn main() {\n    ret\n}\n");
    let e = pack_dir(&s.path("m"), &[]).unwrap_err();
    assert!(e.contains("engine.log"), "{e}");
    // Declaring the namespace makes it pack.
    s.write("m/mod.toml", "[mod]\nid = \"m\"\nversion = \"1.0.0\"\n[permissions]\nnamespaces = [\"engine.log\"]\n");
    pack_dir(&s.path("m"), &[]).expect("declared import packs");
}

#[test]
fn build_paths_stay_inside_the_mod_folder() {
    let s = Scratch::new("inside");
    s.write("m/mod.toml", "[mod]\nid = \"m\"\nversion = \"1.0.0\"\n[build]\nentry = \"../x.efa\"\n");
    let e = pack_dir(&s.path("m"), &[]).unwrap_err();
    assert!(e.contains("inside the mod folder"), "{e}");
    s.write("m/mod.toml", "[mod]\nid = \"m\"\nversion = \"1.0.0\"\n[build]\nassets = \"/etc\"\n");
    s.write("m/src/main.efa", "export fn main() {\n    ret\n}\n");
    let e = pack_dir(&s.path("m"), &[]).unwrap_err();
    assert!(e.contains("inside the mod folder"), "{e}");
}

fn log_index(game: &str, names: &[&str]) -> ApiIndex {
    use efevm::api::{ApiType, HostFn, HostRegistry};
    let mut r: HostRegistry<()> = HostRegistry::new();
    r.set_game(game);
    r.define_namespace("engine.log", 1, "engine", "Logging.").unwrap();
    for name in names {
        r.register(HostFn::new("engine.log", *name).doc("Log a line.").param("text", ApiType::Str), |_, _, _| Ok(efevm::HostOk::Continue))
            .unwrap();
    }
    r.index()
}

#[test]
fn build_api_and_extra_apis_are_merged() {
    let s = Scratch::new("merge");
    let a = log_index("gameA", &["info", "debug"]);
    let b = log_index("gameB", &["info", "warn"]);
    s.write("m/a.efapi", &a.to_json());
    s.write(
        "m/mod.toml",
        "[mod]\nid = \"m\"\nversion = \"1.0.0\"\n[permissions]\nnamespaces = [\"engine.log\"]\n[build]\napi = [\"a.efapi\"]\n",
    );
    s.write(
        "m/src/main.efa",
        "import engine.log.debug\nimport engine.log.warn\nmsg db \"hi\"\nexport fn main() {\n    call engine.log.debug(msg, msg.len)\n    call engine.log.warn(msg, msg.len)\n    ret\n}\n",
    );
    // `warn` is only in the extra index.
    let e = pack_dir(&s.path("m"), &[]).unwrap_err();
    assert!(e.contains("engine.log.warn"), "{e}");
    let p = pack_dir(&s.path("m"), &[&b]).expect("merged");
    let merged = ApiIndex::merge(&[&b, &a]).unwrap();
    assert_eq!(p.module.data().api.as_ref().unwrap().hash, merged.hash());
}

#[test]
fn a_mod_builds_against_another_efmod() {
    let s = Scratch::new("dep");
    let bag_dir = bag(&s);
    let bag_pkg = pack_dir(&bag_dir, &[]).unwrap();
    let bag_file = s.path("bag-1.2.0.efmod");
    std::fs::write(&bag_file, &bag_pkg.bytes).unwrap();

    s.write("shop/mod.toml", SHOP_TOML);
    s.write("shop/src/main.efa", SHOP_MAIN);
    let ix = pack::read_api_input(&bag_file).expect("efmod as api input");
    assert_eq!(ix.functions[0].qualified(), "bag.give");
    let shop = pack_dir(&s.path("shop"), &[&ix]).expect("shop packs against bag.efmod");
    let imports: Vec<String> = shop.module.data().imports.iter().map(|i| format!("{}.{}", i.namespace, i.name)).collect();
    assert_eq!(imports, vec!["bag.give".to_string()]);
    let pkg = read_pkg(&shop.bytes);
    assert_eq!(pkg.manifest.dependencies[0].id, "bag");

    // Without the dependency declared, check_module refuses it.
    s.write("shop/mod.toml", "[mod]\nid = \"shop\"\nversion = \"0.1.0\"\n");
    let e = pack_dir(&s.path("shop"), &[&ix]).unwrap_err();
    assert!(e.contains("bag"), "{e}");
}

#[test]
fn read_api_input_sniffs_content() {
    let s = Scratch::new("sniff");
    let bag_dir = bag(&s);
    let p = pack_dir(&bag_dir, &[]).unwrap();
    std::fs::write(s.path("noext"), &p.bytes).unwrap();
    assert_eq!(pack::read_api_input(&s.path("noext")).unwrap().functions[0].name, "give");
    let json = pack::read_api_input(&s.path("noext")).unwrap().to_json();
    s.write("noext2", &json);
    assert!(pack::read_api_input(&s.path("noext2")).is_ok());
    s.write("junk.bin", "hello");
    assert!(pack::read_api_input(&s.path("junk.bin")).is_err());
}

#[test]
fn cli_pack_inspect_and_api_export() {
    let s = Scratch::new("cli");
    bag(&s);
    let out = s.s("out/bag.efmod");
    std::fs::create_dir_all(s.path("out")).unwrap();
    let o = efescript(&["pack", &s.s("bag"), "-o", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let pkg = read_pkg(&std::fs::read(&out).unwrap());
    assert_eq!(pkg.manifest.id, "bag");

    let o = efescript(&["inspect", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let t = stdout(&o);
    assert!(t.contains("bag 1.2.0"), "{t}");
    assert!(t.contains("give(item: str, count: i32) -> (status: i32)"), "{t}");
    assert!(t.contains("data/items.json"), "{t}");

    let o = efescript(&["api-export", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let ix = ApiIndex::from_json(&stdout(&o)).expect("api-export parses");
    assert_eq!(ix.functions[0].qualified(), "bag.give");
    assert!(ix.namespaces.iter().all(|n| n.owner == "bag"), "{:?}", ix.namespaces);
    assert!(ix.functions.iter().all(|f| f.owner == "bag"));

    // A bare module needs --id.
    let efvm = s.s("bare.efvm");
    std::fs::write(&efvm, pkg.module.encode()).unwrap();
    let o = efescript(&["api-export", &efvm]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("--id"), "{}", stderr(&o));
    let o = efescript(&["api-export", &efvm, "--id", "bag"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let ix = ApiIndex::from_json(&stdout(&o)).unwrap();
    assert_eq!(ix.functions[0].owner, "bag");
    let o = efescript(&["inspect", &efvm]);
    assert!(stdout(&o).contains("give"), "{}", stdout(&o));
}

#[test]
fn cli_builds_against_an_efmod_api() {
    let s = Scratch::new("cli-dep");
    bag(&s);
    s.write("shop/mod.toml", SHOP_TOML);
    s.write("shop/src/main.efa", SHOP_MAIN);
    let bag_file = s.s("bag.efmod");
    let o = efescript(&["pack", &s.s("bag"), "-o", &bag_file]);
    assert!(o.status.success(), "{}", stderr(&o));
    let shop_file = s.s("shop.efmod");
    let o = efescript(&["pack", &s.s("shop"), "--api", &bag_file, "-o", &shop_file]);
    assert!(o.status.success(), "{}", stderr(&o));
    // `build` accepts an .efmod too.
    let o = efescript(&["build", &s.s("shop/src/main.efa"), "--api", &bag_file, "-o", &s.s("shop.efvm")]);
    assert!(o.status.success(), "{}", stderr(&o));
    // A pack failure exits 2 with the reason.
    let o = efescript(&["pack", &s.s("shop")]);
    assert_eq!(o.status.code(), Some(2));
}

fn minimal_wasm_mod() -> Vec<u8> {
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
    wasm
}

#[test]
fn packs_a_wasm_mod_folder_and_efa_mod_uses_it() {
    let s = Scratch::new("wasm");
    let wasm = minimal_wasm_mod();
    s.write(
        "wbag/mod.toml",
        r#"[mod]
id = "wbag"
version = "1.0.0"

[build]
wasm = "mod.wasm"
scratch = 256

[[provide]]
name = "dbl"
doc = "Double `x`."
params = ["x: i32"]
results = ["r: i32"]
"#,
    );
    std::fs::write(s.path("wbag/mod.wasm"), &wasm).unwrap();
    s.write("wbag/assets/info.txt", "wasm-asset");

    let out = s.s("wbag-1.0.0.efmod");
    let o = efescript(&["pack", &s.s("wbag"), "-o", &out]);
    assert!(o.status.success(), "{}", stderr(&o));

    // Deterministic output, contains module.efvm and assets, never mod.wasm.
    let again = pack_dir(&s.path("wbag"), &[]).expect("pack_dir");
    assert_eq!(std::fs::read(&out).unwrap(), again.bytes);
    let pkg = read_pkg(&again.bytes);
    assert_eq!(pkg.manifest.id, "wbag");
    assert_eq!(pkg.asset("info.txt"), Some(&b"wasm-asset"[..]));
    assert!(pkg.ignored.is_empty());
    let iface = pkg.module.data().interface.as_ref().expect("section 13");
    assert_eq!(iface.scratch, Some((1024, 256)));
    assert_eq!(iface.provides[0].name, "dbl");

    // Inspect and api-export work as usual.
    let o = efescript(&["inspect", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stdout(&o).contains("dbl(x: i32) -> (r: i32)"), "{}", stdout(&o));
    let o = efescript(&["api-export", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let ix = ApiIndex::from_json(&stdout(&o)).unwrap();
    assert_eq!(ix.functions[0].qualified(), "wbag.dbl");

    // An .efa mod can pack against the packed wasm mod's .efmod.
    s.write("caller/mod.toml", "[mod]\nid = \"caller\"\nversion = \"0.1.0\"\n[dependencies]\nwbag = \"^1\"\n");
    s.write(
        "caller/src/main.efa",
        "import wbag.dbl\nexport fn main() {\n    reg x, y\n    const.i32 x, 7\n    call wbag.dbl(x) -> y\n    ret\n}\n",
    );
    let o = efescript(&["pack", &s.s("caller"), "--api", &out, "-o", &s.s("caller.efmod")]);
    assert!(o.status.success(), "{}", stderr(&o));

    // `[build] entry = "mod.wasm"` also triggers wasm translation.
    s.write(
        "wentry/mod.toml",
        "[mod]\nid = \"wentry\"\nversion = \"1.0.0\"\n[build]\nentry = \"mod.wasm\"\nscratch = 128\n[[provide]]\nname = \"dbl\"\ndoc = \"Double.\"\nparams = [\"x: i32\"]\nresults = [\"r: i32\"]\n",
    );
    std::fs::write(s.path("wentry/mod.wasm"), &wasm).unwrap();
    let wentry = pack_dir(&s.path("wentry"), &[]).expect("entry = mod.wasm");
    assert_eq!(wentry.module.data().interface.as_ref().unwrap().provides[0].name, "dbl");
}

const BUKE_MOD: &str = r#"[mod]
id = "gems"
version = "0.3.0"

[build]
entry = "src/main.buke"
"#;

const BUKE_MAIN: &str = r#"
@component
class Gem:
    value: i32

@event
class Found:
    value: i32

var total := 0

@provide
func add(value: i32) -> int:
    """Add to the total and return it."""
    total += value
    return total
"#;

/// A `.buke` mod folder packs into a package with `module.roots`, and its API fragment holds
/// the `@component`, the `@event` and the `@provide`.
#[test]
fn packs_a_buke_mod() {
    let dir = Scratch::new("buke");
    dir.write("mod.toml", BUKE_MOD);
    dir.write("src/main.buke", BUKE_MAIN);
    let packed = pack_dir(&dir.0, &[]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(packed.file_name, "gems-0.3.0.efmod");
    let pkg = Package::read(&packed.bytes, &ReadLimits::default()).expect("read back");
    assert!(pkg.roots.as_deref().is_some_and(|r| r.starts_with(b"BKRM")), "{:?}", pkg.roots);
    let api = efemod::api_fragment(&pkg.manifest, &pkg.module).expect("fragment");
    assert_eq!(api, packed.api);
    let gem = api.struct_type("mod:gems/Gem").expect("component");
    assert!(gem.component.is_some() && gem.owner == "mod:gems");
    assert!(api.event("gems", "Found").is_some());
    assert!(api.struct_type("Found").is_some());
    let add = api.function("gems", "add").expect("provide");
    assert_eq!(add.doc, "Add to the total and return it.");
}

#[test]
fn packed_buke_mod_emits_v2_metadata_with_digest() {
    let dir = Scratch::new("buke-v2");
    dir.write("mod.toml", BUKE_MOD);
    dir.write("src/main.buke", BUKE_MAIN);
    let packed = pack_dir(&dir.0, &[]).unwrap_or_else(|e| panic!("{e}"));
    let pkg = Package::read(&packed.bytes, &ReadLimits::default()).expect("read back");
    let raw = pkg.roots.as_deref().expect("module.roots present");
    let decoded = buke::metadata::decode(raw).expect("decode BKRM");
    assert_eq!(decoded.version, buke::metadata::META_VERSION_V2);
    assert!(decoded.module_digest.is_some(), "packed v2 metadata must carry module digest");
    decoded.meta.validate_for_module(&pkg.module).expect("validate against packed module");
}

/// A dependency passed as a `.efmod` (`--api dep.efmod`) brings its declared components, so
/// both `.efa` and `.buke` mods can be built against them.
#[test]
fn efmod_api_input_includes_components() {
    let s = Scratch::new("efmod-components");
    // A Buke `@component` and a mod.toml `[[meta.component]]` in the same dependency.
    let toml = format!("{BUKE_MOD}\n[[meta.component]]\nname = \"Chest\"\nfields = [{{ name = \"gold\", type = \"i32\" }}]\n");
    s.write("gems/mod.toml", &toml);
    s.write("gems/src/main.buke", BUKE_MAIN);
    let packed = pack_dir(&s.path("gems"), &[]).unwrap_or_else(|e| panic!("{e}"));
    let dep = s.path("gems.efmod");
    std::fs::write(&dep, &packed.bytes).expect("write package");

    let ix = pack::read_api_input(&dep).expect("efmod as api input");
    assert_eq!(ix, packed.api);
    for name in ["mod:gems/Gem", "mod:gems/Chest"] {
        let t = ix.struct_type(name).unwrap_or_else(|| panic!("{name} missing"));
        assert!(t.component.is_some() && t.owner == "mod:gems", "{t:?}");
    }

    // The same through `[build] api`, which is how a mod folder names a dependency package.
    s.write(
        "user/mod.toml",
        "[mod]\nid = \"user\"\nversion = \"0.1.0\"\n[dependencies]\ngems = \"^0.3\"\n[build]\napi = [\"gems.efmod\"]\n",
    );
    std::fs::copy(&dep, s.path("user/gems.efmod")).expect("copy package");
    s.write("user/src/main.efa", "export fn main() {\n    ret\n}\n");
    pack_dir(&s.path("user"), &[]).unwrap_or_else(|e| panic!("{e}"));
    let out = efescript(&["api-export", &s.s("gems.efmod")]);
    assert!(out.status.success(), "{}", stderr(&out));
    let exported = ApiIndex::from_json(&stdout(&out)).expect("json");
    assert!(exported.struct_type("mod:gems/Chest").is_some());
}

#[test]
fn shader_mod_compiles_wesl_resolves_efe_strips_private_and_is_deterministic() {
    let s = Scratch::new("shaders");
    let make_dir = |name: &str| {
        s.write(&format!("{name}/mod.toml"), "[mod]\nid = \"fx\"\nversion = \"1.0.0\"\n");
        s.write(&format!("{name}/src/main.efa"), "export fn main() {\n    ret\n}\n");
        s.write(
            &format!("{name}/assets/shaders/effect.wesl"),
            "import efe::view::view;\n\
             import efe::effect::{EffectIn, scene_color, scene_depth, scene_sampler, params};\n\
             import package::helpers_a::tint_a;\n\
             import package::helpers_b::tint_b;\n\
             @fragment\n\
             fn fs_main(input: EffectIn) -> @location(0) vec4<f32> {\n\
                 let c = textureSampleLevel(scene_color, scene_sampler, input.uv, 0.0);\n\
                 let d = textureLoad(scene_depth, vec2<i32>(input.position.xy), 0).x;\n\
                 return vec4<f32>(c.rgb * tint_a(d) * tint_b(view.eye_exposure.w + params.slots[0].x), 1.0);\n\
             }\n",
        );
        s.write(
            &format!("{name}/assets/shaders/helpers_a.wesl"),
            "fn tint_a(x: f32) -> f32 { return x; }\nfn dead_private() -> f32 { return 7.0; }\n",
        );
        s.write(&format!("{name}/assets/shaders/helpers_b.wesl"), "fn tint_b(x: f32) -> f32 { return x; }\n");
        s.path(name)
    };
    let dir = make_dir("fx");
    let first = pack_dir(&dir, &[]).expect("pack shaders");
    let second = pack_dir(&dir, &[]).expect("pack shaders again");
    assert_eq!(first.bytes, second.bytes);

    let pkg = read_pkg(&first.bytes);
    let wgsl = std::str::from_utf8(pkg.asset("shaders/effect.wgsl").expect("compiled wgsl")).expect("utf8");
    assert!(wgsl.contains("fn fs_main"));
    assert!(!wgsl.contains("dead_private"));
    assert!(pkg.asset("shaders/effect.wesl").is_none());
    assert!(pkg.asset("shaders/helpers_a.wesl").is_none());
    assert!(pkg.asset("shaders/helpers_a.wgsl").is_none());
    assert!(pkg.asset("shaders/helpers_b.wesl").is_none());
    assert!(pkg.asset("shaders/helpers_b.wgsl").is_none());
}

#[test]
fn inspect_prints_shader_loops_permission_only_when_set() {
    let s = Scratch::new("inspect-shader-perms");
    s.write("no_loops/mod.toml", "[mod]\nid = \"nl\"\nversion = \"1.0.0\"\n[permissions.shader]\nfragment = true\n");
    s.write("no_loops/src/main.efa", "export fn main() {\n    ret\n}\n");
    let nl = s.s("no_loops.efmod");
    assert!(efescript(&["pack", &s.s("no_loops"), "-o", &nl]).status.success());
    let out_nl = stdout(&efescript(&["inspect", &nl]));
    assert!(out_nl.contains("  shader fragment\n"), "{out_nl}");
    assert!(!out_nl.contains("loops"), "{out_nl}");

    s.write("with_loops/mod.toml", "[mod]\nid = \"wl\"\nversion = \"1.0.0\"\n[permissions.shader]\nfragment = true\nloops = true\n");
    s.write("with_loops/src/main.efa", "export fn main() {\n    ret\n}\n");
    let wl = s.s("with_loops.efmod");
    assert!(efescript(&["pack", &s.s("with_loops"), "-o", &wl]).status.success());
    let out_wl = stdout(&efescript(&["inspect", &wl]));
    assert!(out_wl.contains("  shader fragment, loops\n"), "{out_wl}");
}

#[test]
fn shader_mod_rejects_traversal_collision_and_cycle() {
    let s = Scratch::new("shaders-bad");
    let base = |name: &str| {
        s.write(&format!("{name}/mod.toml"), "[mod]\nid = \"fx\"\nversion = \"1.0.0\"\n");
        s.write(&format!("{name}/src/main.efa"), "export fn main() {\n    ret\n}\n");
        s.path(name)
    };

    // Import escaping `shaders/`.
    let d = base("trav");
    s.write(
        "trav/assets/shaders/fx.wesl",
        "import super::super::secret::x;\n@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(x); }\n",
    );
    let e = pack_dir(&d, &[]).unwrap_err();
    assert!(e.contains("escapes"), "{e}");

    // Collision between .wesl and .wgsl sharing the same output path.
    let d = base("col");
    s.write("col/assets/shaders/fx.wesl", "@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }\n");
    s.write("col/assets/shaders/fx.wgsl", "@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\n");
    let e = pack_dir(&d, &[]).unwrap_err();
    assert!(e.contains("collision"), "{e}");

    // Module dependency cycle.
    let d = base("cyc");
    s.write("cyc/assets/shaders/a.wesl", "import package::b::fb;\nfn fa() -> f32 { return fb(); }\n");
    s.write("cyc/assets/shaders/b.wesl", "import package::a::fa;\nfn fb() -> f32 { return fa(); }\n");
    let e = pack_dir(&d, &[]).unwrap_err();
    assert!(e.contains("cycle"), "{e}");
}

#[test]
fn mod_without_shaders_packs_identically_to_direct_write() {
    let s = Scratch::new("no-shaders");
    let dir = bag(&s);
    let packed = pack_dir(&dir, &[]).expect("pack");
    let src = efa::asm::FsSource::with_prefix(&dir, "");
    let assets = efa::mod_folder::list_assets(&dir).expect("list");
    let built = efa::mod_folder::build_mod(&src, None, &assets, &efa::mod_folder::BuildLimits::default()).expect("build");
    let direct =
        efemod::Package::write_with_roots(&built.manifest, &built.module.encode(), built.roots.as_deref(), &built.assets).expect("write");
    assert_eq!(packed.bytes, direct);
}

#[test]
fn cli_pack_and_inspect_efa_systems_format_2_and_untagged_format_1() {
    use efemod::{Side, SystemDecl, SystemKind};

    let s = Scratch::new("efa-systems");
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
";
    s.write("untagged/mod.toml", "[mod]\nid = \"arena\"\nversion = \"1.0.0\"\n");
    s.write("untagged/src/main.efa", efa_src);
    let untagged_out = s.s("untagged.efmod");
    let o = efescript(&["pack", &s.s("untagged"), "-o", &untagged_out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let untagged_bytes = std::fs::read(&untagged_out).unwrap();
    let untagged_pkg = read_pkg(&untagged_bytes);
    assert_eq!(untagged_pkg.manifest.format_version(), 1);
    assert!(untagged_pkg.manifest.systems.is_empty());
    assert!(!untagged_pkg.manifest.to_json().contains("\"systems\""));
    let golden = Package::write(&untagged_pkg.manifest, &untagged_pkg.module_bytes, &untagged_pkg.assets).unwrap();
    assert_eq!(untagged_bytes, golden);
    let insp_untagged = stdout(&efescript(&["inspect", &untagged_out]));
    assert!(!insp_untagged.contains("format_version:"), "{insp_untagged}");
    assert!(!insp_untagged.contains("\nsystems:"), "{insp_untagged}");

    let toml_v2 = r#"[mod]
id = "arena"
version = "1.0.0"

[[system]]
export = "score_tick"
kind = "frame"
side = "Server"

[[system]]
export = "update_hud"
kind = "frame"
side = "Client"

[[system]]
export = "follow_camera"
kind = "entity"
side = "Client"
"#;
    s.write("tagged/mod.toml", toml_v2);
    s.write("tagged/src/main.efa", efa_src);
    let out1 = s.s("tagged1.efmod");
    let out2 = s.s("tagged2.efmod");
    let o1 = efescript(&["pack", &s.s("tagged"), "-o", &out1]);
    let o2 = efescript(&["pack", &s.s("tagged"), "-o", &out2]);
    assert!(o1.status.success(), "{}", stderr(&o1));
    assert!(o2.status.success(), "{}", stderr(&o2));
    let bytes1 = std::fs::read(&out1).unwrap();
    assert_eq!(bytes1, std::fs::read(&out2).unwrap());
    let pkg = read_pkg(&bytes1);
    assert_eq!(pkg.manifest.format_version(), 2);
    assert_eq!(
        pkg.manifest.systems,
        vec![
            SystemDecl { export: "score_tick".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "update_hud".into(), kind: SystemKind::Frame, side: Side::Client },
            SystemDecl { export: "follow_camera".into(), kind: SystemKind::Entity, side: Side::Client },
        ]
    );
    // CLI output matches in-memory `build_mod` + `Package::write_with_roots`.
    let src = efa::asm::FsSource::with_prefix(s.path("tagged"), "");
    let built = efa::mod_folder::build_mod(&src, None, &[], &efa::mod_folder::BuildLimits::default()).unwrap();
    let in_mem = Package::write_with_roots(&built.manifest, &built.module.encode(), built.roots.as_deref(), &built.assets).unwrap();
    assert_eq!(bytes1, in_mem);

    let o = efescript(&["inspect", &out1]);
    assert!(o.status.success(), "{}", stderr(&o));
    let insp = stdout(&o);
    assert!(insp.contains("  format_version: 2\n"), "{insp}");
    assert!(insp.contains("\nsystems:\n  score_tick frame Server\n  update_hud frame Client\n  follow_camera entity Client\n"), "{insp}");
}

#[test]
fn cli_pack_and_inspect_wasm_systems() {
    use efemod::{Side, SystemDecl, SystemKind};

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

    let s = Scratch::new("wasm-systems");
    s.write(
        "wmod/mod.toml",
        "[mod]\nid = \"wmod\"\nversion = \"1.0.0\"\n[build]\nwasm = \"mod.wasm\"\n\
         [[system]]\nexport = \"tick\"\nkind = \"frame\"\nside = \"Server\"\n\
         [[system]]\nexport = \"mover\"\nkind = \"entity\"\nside = \"Hybrid\"\n",
    );
    std::fs::write(s.path("wmod/mod.wasm"), &wasm).unwrap();
    let out = s.s("wmod.efmod");
    let o = efescript(&["pack", &s.s("wmod"), "-o", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let pkg = read_pkg(&std::fs::read(&out).unwrap());
    assert_eq!(pkg.manifest.format_version(), 2);
    assert_eq!(
        pkg.manifest.systems,
        vec![
            SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "mover".into(), kind: SystemKind::Entity, side: Side::Hybrid },
        ]
    );
    let insp = stdout(&efescript(&["inspect", &out]));
    assert!(insp.contains("  format_version: 2\n"), "{insp}");
    assert!(insp.contains("\nsystems:\n  tick frame Server\n  mover entity Hybrid\n"), "{insp}");
}

#[test]
fn cli_pack_and_inspect_buke_systems_and_rejects_contradicting_mod_toml() {
    use efemod::{Side, SystemDecl, SystemKind};

    let s = Scratch::new("buke-systems");
    let buke_src = "\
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
    s.write("bmod/mod.toml", "[mod]\nid = \"bmod\"\nversion = \"1.0.0\"\n[build]\nentry = \"src/main.buke\"\n");
    s.write("bmod/src/main.buke", buke_src);
    let out = s.s("bmod.efmod");
    let o = efescript(&["pack", &s.s("bmod"), "-o", &out]);
    assert!(o.status.success(), "{}", stderr(&o));
    let bytes = std::fs::read(&out).unwrap();
    let pkg = read_pkg(&bytes);
    assert_eq!(pkg.manifest.format_version(), 2);
    assert_eq!(
        pkg.manifest.systems,
        vec![
            SystemDecl { export: "update_score".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "CameraFollow".into(), kind: SystemKind::Entity, side: Side::Client },
            SystemDecl { export: "update_clock".into(), kind: SystemKind::Frame, side: Side::Hybrid },
        ]
    );
    let insp = stdout(&efescript(&["inspect", &out]));
    assert!(insp.contains("  format_version: 2\n"), "{insp}");
    assert!(
        insp.contains("\nsystems:\n  update_score frame Server\n  CameraFollow entity Client\n  update_clock frame Hybrid\n"),
        "{insp}"
    );

    // Contradicting mod.toml fails with exit 2 and names both files.
    s.write(
        "bmod/mod.toml",
        "[mod]\nid = \"bmod\"\nversion = \"1.0.0\"\n[build]\nentry = \"src/main.buke\"\n\
         [[system]]\nexport = \"update_score\"\nkind = \"frame\"\nside = \"Client\"\n",
    );
    let o = efescript(&["pack", &s.s("bmod"), "-o", &s.s("bad.efmod")]);
    assert_eq!(o.status.code(), Some(2));
    let err = stderr(&o);
    assert!(err.contains("update_score") && err.contains("src/main.buke") && err.contains("mod.toml"), "{err}");
}
