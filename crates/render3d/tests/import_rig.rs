//! Skins and animations: what is accepted, everything that is refused, and that nothing panics.
//! Also built for wasm32 (see `structure.md`).

mod common;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use common::{Glb, floats};
use efeengine_render3d::contract::{ImportErrorKind as Kind, ImportWarningKind, Location, ModelAsset};
use efeengine_render3d::{ImportError, ImportLimits, ImportedModel, fixtures, import_glb};
use serde_json::{Value, json};

fn character() -> Glb {
    Glb::parse(&fixtures::write_glb(&fixtures::character()))
}

fn accepted(glb: &Glb) -> ImportedModel {
    import_glb(&glb.bytes(), &ImportLimits::untrusted()).unwrap()
}

fn error(glb: &Glb, limits: &ImportLimits) -> ImportError {
    match import_glb(&glb.bytes(), limits) {
        Ok(_) => panic!("accepted"),
        Err(e) => e,
    }
}

fn edit(change: impl FnOnce(&mut Glb)) -> ImportError {
    let mut glb = character();
    change(&mut glb);
    error(&glb, &ImportLimits::untrusted())
}

#[track_caller]
fn invalid(e: ImportError) {
    assert!(matches!(e.kind, Kind::Invalid(_)), "{e}");
}

#[track_caller]
fn unsupported(e: ImportError) {
    assert!(matches!(e.kind, Kind::Unsupported(_)), "{e}");
}

/// The accessor number behind a JSON pointer.
fn number(glb: &mut Glb, pointer: &str) -> usize {
    glb.at(pointer).as_u64().unwrap() as usize
}

/// Where in the BIN chunk the data of the accessor at `pointer` begins.
fn start(glb: &mut Glb, pointer: &str) -> usize {
    let accessor = number(glb, pointer);
    let view = glb.json["accessors"][accessor]["bufferView"].as_u64().unwrap() as usize;
    glb.json["bufferViews"][view]["byteOffset"].as_u64().unwrap() as usize
}

fn patch(glb: &mut Glb, pointer: &str, element: usize, bytes: &[u8]) {
    let at = start(glb, pointer) + element;
    glb.bin[at..at + bytes.len()].copy_from_slice(bytes);
}

/// Point the accessor at `pointer` at new data of its own.
fn replace(glb: &mut Glb, pointer: &str, data: &[u8], component: u32, count: usize, kind: &str, normalized: bool) {
    let view = glb.view(data, None);
    let accessor = glb.accessor(view, 0, component, count, kind);
    glb.json["accessors"][accessor]["normalized"] = json!(normalized);
    *glb.at(pointer) = json!(accessor);
}

const JOINTS: &str = "/meshes/0/primitives/0/attributes/JOINTS_0";
const WEIGHTS: &str = "/meshes/0/primitives/0/attributes/WEIGHTS_0";
const BIND: &str = "/skins/0/inverseBindMatrices";
const TIMES: &str = "/animations/0/samplers/0/input";
const TURNS: &str = "/animations/0/samplers/0/output";

fn vertices() -> usize {
    fixtures::character().geometries[0].vertices.len()
}

fn skin_of(model: &ModelAsset) -> &[efeengine_render3d::contract::SkinVertex] {
    &model.geometries[0].skin
}

#[test]
fn every_weight_and_joint_type_is_read() {
    let original = fixtures::character();
    let weights = |f: fn(f32) -> Vec<u8>| skin_of(&original).iter().flat_map(|v| v.weights.map(f)).flatten().collect::<Vec<u8>>();
    let joints: Vec<u8> = skin_of(&original).iter().flat_map(|v| v.joints.map(u16::to_le_bytes)).flatten().collect();
    let mut short = character();
    replace(&mut short, JOINTS, &joints, 5123, vertices(), "VEC4", false);
    assert_eq!(accepted(&short).model, original);
    for (component, data) in [
        (5121, weights(|w| vec![(w * 255.0).round() as u8])),
        (5123, weights(|w| ((w * 65535.0).round() as u16).to_le_bytes().to_vec())),
        // not summing to 1: scaled
        (5126, weights(|w| (w * 3.0).to_le_bytes().to_vec())),
    ] {
        let mut glb = character();
        replace(&mut glb, WEIGHTS, &data, component, vertices(), "VEC4", component != 5126);
        let model = accepted(&glb).model;
        for (got, want) in skin_of(&model).iter().zip(skin_of(&original)) {
            assert!((got.weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
            assert!(got.weights.iter().zip(want.weights).all(|(a, b)| (a - b).abs() < 0.01), "{got:?} {want:?}");
        }
    }
}

#[test]
fn bad_skin_vertices() {
    // vertex 0 is wholly on joint 0; the arm has 3 joints
    invalid(edit(|g| patch(g, JOINTS, 0, &[3])));
    invalid(edit(|g| patch(g, JOINTS, 0, &[255])));
    let mut unused = character();
    patch(&mut unused, JOINTS, 3, &[200]);
    assert_eq!(skin_of(&accepted(&unused).model)[0].joints[3], 0, "an index without weight does not matter");
    for bad in [f32::NAN, f32::INFINITY, -0.5, 1e30] {
        invalid(edit(|g| patch(g, WEIGHTS, 0, &bad.to_le_bytes())));
    }
    let mut empty = character();
    patch(&mut empty, WEIGHTS, 0, &floats(&[0.0; 4]));
    let imported = accepted(&empty);
    assert_eq!(skin_of(&imported.model)[0].weights, [1.0, 0.0, 0.0, 0.0]);
    assert!(imported.warnings.iter().any(|w| matches!(w.kind, ImportWarningKind::Ignored(s) if s.contains("without weights"))));

    unsupported(edit(|g| replace(g, JOINTS, &floats(&vec![0.0; 4 * vertices()]), 5126, vertices(), "VEC4", false)));
    unsupported(edit(|g| replace(g, JOINTS, &vec![0; 4 * vertices()], 5121, vertices(), "VEC4", true)));
    unsupported(edit(|g| replace(g, WEIGHTS, &vec![0; 4 * vertices()], 5121, vertices(), "VEC4", false)));
    unsupported(edit(|g| replace(g, WEIGHTS, &floats(&vec![1.0; 3 * vertices()]), 5126, vertices(), "VEC3", false)));
    invalid(edit(|g| replace(g, WEIGHTS, &floats(&[1.0; 4]), 5126, 1, "VEC4", false)));
    invalid(edit(|g| {
        g.remove("/meshes/0/primitives/0/attributes", "WEIGHTS_0");
    }));
    invalid(edit(|g| {
        g.remove("/meshes/0/primitives/0/attributes", "WEIGHTS_0");
        g.remove("/meshes/0/primitives/0/attributes", "JOINTS_0");
    }));
}

#[test]
fn a_mesh_without_a_skinned_node_keeps_no_skin() {
    let mut glb = character();
    glb.remove("/nodes/1", "skin");
    let imported = accepted(&glb);
    assert!(imported.model.geometries.iter().all(|g| g.skin.is_empty()));
    assert!(imported.model.rig.skins.is_empty());
    let ignored: Vec<_> =
        imported.warnings.iter().filter_map(|w| if let ImportWarningKind::Ignored(s) = w.kind { Some(s) } else { None }).collect();
    assert!(ignored.contains(&"skin") && ignored.contains(&"skin attributes"), "{ignored:?}");
}

#[test]
fn bad_skins() {
    let at = |e: &ImportError| assert_eq!(e.at, Location::Skin(0), "{e}");
    for joints in [json!([]), json!([2, 2, 4]), json!([2, 3, 6]), json!([2, 3, -1]), json!("x")] {
        let e = edit(|g| *g.at("/skins/0/joints") = joints.clone());
        invalid(e.clone());
        at(&e);
    }
    invalid(edit(|g| {
        g.set("/nodes/1", "skin", json!(1));
    }));
    invalid(edit(|g| {
        g.set("/nodes/0", "skin", json!(0));
    }));
    invalid(edit(|g| {
        g.set("/skins/0", "skeleton", json!(99));
    }));
    // a joint outside the scene
    invalid(edit(|g| {
        let outside = g.push("nodes", json!({}));
        *g.at("/skins/0/joints/2") = json!(outside);
    }));
    invalid(edit(|g| {
        let bind = number(g, BIND);
        g.json["accessors"][bind]["count"] = json!(2);
    }));
    for kind in ["VEC4", "MAT3", "SCALAR"] {
        unsupported(edit(|g| {
            let bind = number(g, BIND);
            g.json["accessors"][bind]["type"] = json!(kind);
        }));
    }
    invalid(edit(|g| patch(g, BIND, 0, &f32::NAN.to_le_bytes())));
    invalid(edit(|g| patch(g, BIND, 12, &1.0f32.to_le_bytes())));
    // without matrices the joints' rest pose is the bind pose's inverse of nothing: identity
    let mut none = character();
    none.remove("/skins/0", "inverseBindMatrices");
    assert!(accepted(&none).model.rig.skins[0].inverse_bind.iter().all(|m| m[3] == [0.0, 0.0, 0.0, 1.0]));
}

#[test]
fn bad_animations() {
    for times in [[0.0, 0.0], [1.0, 0.0], [-1.0, 1.0], [0.0, f32::NAN], [0.0, f32::INFINITY], [0.0, 1e30]] {
        invalid(edit(|g| patch(g, TIMES, 0, &floats(&times))));
    }
    for bad in [f32::NAN, f32::INFINITY, 1e30] {
        invalid(edit(|g| patch(g, TURNS, 0, &bad.to_le_bytes())));
    }
    invalid(edit(|g| patch(g, TURNS, 0, &floats(&[0.0; 4]))));
    invalid(edit(|g| {
        let times = number(g, TIMES);
        g.json["accessors"][times]["count"] = json!(1);
    }));
    invalid(edit(|g| {
        g.set("/animations/0/samplers/0", "interpolation", json!("BEZIER"));
    }));
    // cubic needs three values per key
    invalid(edit(|g| {
        g.set("/animations/0/samplers/0", "interpolation", json!("CUBICSPLINE"));
    }));
    unsupported(edit(|g| {
        let turns = number(g, TURNS);
        g.json["accessors"][turns]["type"] = json!("VEC3");
    }));
    unsupported(edit(|g| {
        let times = number(g, TIMES);
        g.json["accessors"][times]["componentType"] = json!(5125);
    }));
    for (pointer, value) in [
        ("/animations/0/channels/0/sampler", json!(9)),
        ("/animations/0/channels/0/target/node", json!(99)),
        ("/animations/0/samplers/0/input", json!(9999)),
        ("/animations/0/samplers/0/output", json!(null)),
    ] {
        invalid(edit(|g| *g.at(pointer) = value));
    }
    invalid(edit(|g| {
        g.remove("/animations/0/channels/0", "target");
    }));
    invalid(edit(|g| {
        g.remove("/animations/0/channels/0", "sampler");
    }));
    // two channels for one thing
    invalid(edit(|g| {
        let channel = g.json["animations"][0]["channels"][0].clone();
        g.at("/animations/0/channels").as_array_mut().unwrap().push(channel);
    }));
    let e = edit(|g| {
        let node = g.json["nodes"][3].as_object_mut().unwrap();
        node.clear();
        node.insert("matrix".into(), json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1, 0, 1]));
        node.insert("children".into(), json!([4]));
    });
    invalid(e.clone());
    assert_eq!(e.at, Location::Node(3));
}

#[test]
fn what_cannot_be_played_is_left_out_with_a_warning() {
    let mut glb = character();
    glb.set("/animations/1/channels/0/target", "path", json!("weights"));
    glb.remove("/animations/2/channels/0/target", "node");
    let imported = accepted(&glb);
    let names: Vec<_> = imported.model.rig.clips.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["bend"]);
    let warned = |s: &str| imported.warnings.iter().any(|w| matches!(w.kind, ImportWarningKind::Ignored(x) if x == s));
    assert!(warned("morph weight animation") && warned("animation channel without a node") && warned("animation"));
}

#[test]
fn integer_rotations_are_accepted() {
    let mut glb = character();
    let half = (std::f32::consts::FRAC_1_SQRT_2 * 32767.0).round() as i16;
    let keys: Vec<u8> = [0, 0, 0, 32767, 0, 0, half, half].iter().flat_map(|v: &i16| v.to_le_bytes()).collect();
    replace(&mut glb, TURNS, &keys, 5122, 2, "VEC4", true);
    let model = accepted(&glb).model;
    let efeengine_render3d::contract::ChannelValues::Rotation(values) = &model.rig.clips[0].channels[0].values else { panic!() };
    assert!((values[1][2] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
}

#[test]
fn every_limit_of_skins_and_animations() {
    let base = ImportLimits::untrusted();
    let glb = character();
    let of = |limits: ImportLimits| match error(&glb, &limits).kind {
        Kind::Limit { what, .. } => what,
        other => panic!("{other}"),
    };
    assert_eq!(of(ImportLimits { skins: 0, ..base }), "skins");
    assert_eq!(of(ImportLimits { joints: 2, ..base }), "joints per skin");
    assert_eq!(of(ImportLimits { clips: 2, ..base }), "animations");
    assert_eq!(of(ImportLimits { channels: 3, ..base }), "animation channels");
    assert_eq!(of(ImportLimits { keyframes: 9, ..base }), "keyframes");

    // 129 joints are a clean error, whatever the limit is set to
    let chain = Glb::parse(&fixtures::write_glb(&fixtures::chain(129, 3)));
    for joints in [128, u32::MAX] {
        let e = error(&chain, &ImportLimits { joints, ..ImportLimits::trusted() });
        assert!(matches!(e.kind, Kind::Limit { what: "joints per skin", value: 129, limit: 128 }), "{e}");
    }
    assert!(import_glb(&fixtures::write_glb(&fixtures::chain(128, 3)), &ImportLimits::trusted()).is_ok());

    // shared accessors cannot expand past the keyframe limit
    let mut glb = character();
    let animation = glb.json["animations"][0].clone();
    glb.json["animations"] = (0..50).map(|_| animation.clone()).collect();
    let e = error(&glb, &ImportLimits { keyframes: 100, ..base });
    assert!(matches!(e.kind, Kind::Limit { what: "keyframes", .. }), "{e}");
}

#[test]
fn hostile_numbers_in_every_new_field() {
    let huge = [json!(u64::MAX), json!(1u64 << 32), json!(4_000_000_000u32), json!(-1), json!(1.5), json!("0"), json!(null)];
    let fields = [
        "/nodes/1/skin",
        "/skins/0/joints/0",
        BIND,
        TIMES,
        TURNS,
        JOINTS,
        WEIGHTS,
        "/animations/0/channels/0/sampler",
        "/animations/0/channels/0/target/node",
    ];
    for field in fields {
        for value in &huge {
            let mut glb = character();
            *glb.at(field) = value.clone();
            error(&glb, &ImportLimits::untrusted());
        }
    }
    for key in ["count", "byteOffset", "componentType", "bufferView"] {
        for pointer in [BIND, TIMES, TURNS, JOINTS, WEIGHTS] {
            for value in &huge {
                let mut glb = character();
                let accessor = number(&mut glb, pointer);
                glb.json["accessors"][accessor][key] = value.clone();
                error(&glb, &ImportLimits::untrusted());
            }
        }
    }
}

#[test]
fn every_truncation_is_an_error() {
    let bytes = fixtures::write_glb(&fixtures::character());
    let limits = ImportLimits::untrusted();
    let step = if cfg!(target_arch = "wasm32") { 17 } else { 1 };
    for len in (0..bytes.len()).step_by(step) {
        assert!(import_glb(&bytes[..len], &limits).is_err(), "{len}");
        if len >= 12 {
            let mut cut = bytes[..len].to_vec();
            cut[8..12].copy_from_slice(&(len as u32).to_le_bytes());
            let _ = import_glb(&cut, &limits);
        }
    }
    let glb = character();
    for len in (0..glb.bin.len()).step_by(4 * step) {
        let cut = Glb { json: glb.json.clone(), bin: glb.bin[..len].to_vec() };
        assert!(import_glb(&cut.bytes(), &limits).is_err(), "{len}");
    }
}

/// xorshift: the same cases on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

const NUMBERS: [i64; 14] = [0, 1, 2, 3, 4, 5, 6, 16, 5121, 5123, 5126, u32::MAX as i64, i64::MAX, -1];
const STRINGS: [&str; 10] = ["SCALAR", "VEC3", "VEC4", "MAT4", "STEP", "CUBICSPLINE", "translation", "rotation", "scale", "weights"];

fn mutate(value: &mut Value, random: &mut Random) {
    match value {
        Value::Object(map) => {
            let Some(key) = map.keys().nth(random.below(map.len())).cloned() else { return };
            if random.below(20) == 0 {
                map.remove(&key);
            } else if let Some(child) = map.get_mut(&key) {
                mutate(child, random);
            }
        }
        Value::Array(items) => {
            let at = random.below(items.len());
            match random.below(10) {
                0 if !items.is_empty() => drop(items.remove(at)),
                1 if !items.is_empty() && items.len() < 64 => items.push(items[at].clone()),
                _ => {
                    if let Some(item) = items.get_mut(at) {
                        mutate(item, random);
                    }
                }
            }
        }
        Value::String(s) => *s = STRINGS[random.below(STRINGS.len())].into(),
        other => *other = json!(NUMBERS[random.below(NUMBERS.len())]),
    }
}

#[test]
fn mutations_never_panic() {
    let cases = if cfg!(target_arch = "wasm32") { 1_000 } else { 20_000 };
    let limits = ImportLimits::untrusted();
    let seed = Glb::parse(&fixtures::write_glb(&fixtures::chain(4, 3)));
    let arm = character();
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    let mut good = 0;
    for case in 0..cases {
        let mut glb = if case % 2 == 0 { seed.clone() } else { arm.clone() };
        // mostly the new parts of the document
        for _ in 0..=random.below(3) {
            let key = ["animations", "skins", "nodes", "accessors", "meshes"][random.below(5)];
            mutate(&mut glb.json[key], &mut random);
        }
        for _ in 0..random.below(6) {
            let at = random.below(glb.bin.len());
            glb.bin[at] = [0, 1, 0x7f, 0x80, 0xff, glb.bin[at] ^ 1][random.below(6)];
        }
        if let Ok(imported) = import_glb(&glb.bytes(), &limits) {
            good += 1;
            check(&imported.model);
        }
    }
    assert!(good > cases / 20, "{good}");
}

/// What the rest of the crate relies on.
fn check(model: &ModelAsset) {
    let rig = &model.rig;
    for skin in &rig.skins {
        assert!(skin.joints.len() <= 128 && skin.joints.len() == skin.inverse_bind.len());
        assert!(skin.joints.iter().all(|&j| (j as usize) < model.nodes.len()));
    }
    for part in &model.parts {
        let geometry = &model.geometries[part.geometry as usize];
        if let Some(skin) = rig.skin_of(part.node) {
            assert_eq!(geometry.skin.len(), geometry.vertices.len());
            for v in &geometry.skin {
                assert!(v.joints.iter().all(|&j| usize::from(j) < rig.skins[skin as usize].joints.len()));
                assert!((v.weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
            }
        }
    }
    for channel in rig.clips.iter().flat_map(|c| &c.channels) {
        assert!((channel.target as usize) < rig.targets.len());
        assert!(channel.times.windows(2).all(|w| w[0] < w[1]) && channel.times.iter().all(|t| t.is_finite()));
    }
}

/// One mesh drawn under `skins` skins (copies of its own), and once more under the first.
fn under_skins(mesh_sides: u32, skins: u32) -> Glb {
    let mut glb = Glb::parse(&fixtures::write_glb(&fixtures::chain(32, mesh_sides)));
    let skin = glb.json["skins"][0].clone();
    for n in 1..=skins {
        let used = if n < skins {
            glb.json["skins"].as_array_mut().unwrap().push(skin.clone());
            n
        } else {
            0
        };
        let node = glb.push("nodes", json!({ "mesh": 0, "skin": used }));
        glb.json["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(node));
    }
    glb
}

/// Publishing a model visits every vertex once per skin that draws it, on the calling thread.
#[test]
fn a_mesh_under_many_skins_is_bounded() {
    let vertices = fixtures::chain(32, 255).geometries[0].vertices.len() as u32;
    let base = ImportLimits::untrusted();
    let limits = |skinned_vertices| ImportLimits { skinned_vertices, ..base };
    // four skins, the first of them twice: four passes over the mesh
    let glb = under_skins(255, 4);
    import_glb(&glb.bytes(), &limits(4 * vertices)).unwrap();
    let e = error(&glb, &limits(4 * vertices - 1));
    assert!(matches!(e.kind, Kind::Limit { what: "skinned vertices", value, .. } if value == u64::from(4 * vertices)), "{e}");

    // a small file that would cost over a million: refused by the preset for outside input
    let glb = under_skins(255, 64);
    assert!(64 * vertices > base.skinned_vertices && glb.bytes().len() < 2 << 20);
    let e = error(&glb, &base);
    assert!(matches!(e.kind, Kind::Limit { what: "skinned vertices", limit: 1_000_000, .. }), "{e}");
    assert!(import_glb(&glb.bytes(), &ImportLimits::trusted()).is_ok());
}
