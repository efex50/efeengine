//! Everything the importer refuses, and that nothing makes it panic. Also run on wasm32 (see
//! `structure.md`), where `usize` is 32 bits and a panic aborts.

mod common;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use common::{Glb, floats, triangle};
use efeengine_core::render::Image;
use efeengine_render3d::contract::{ImportErrorKind as Kind, Location};
use efeengine_render3d::{ImportError, ImportLimits, fixtures, import_glb};
use serde_json::{Value, json};

fn error(bytes: &[u8], limits: &ImportLimits) -> ImportError {
    match import_glb(bytes, limits) {
        Ok(_) => panic!("accepted"),
        Err(e) => e,
    }
}

fn rejected(glb: &Glb) -> ImportError {
    error(&glb.bytes(), &ImportLimits::untrusted())
}

fn edit(change: impl FnOnce(&mut Glb)) -> ImportError {
    let mut glb = Glb::test();
    change(&mut glb);
    rejected(&glb)
}

#[track_caller]
fn unsupported(e: ImportError, at: Location) {
    assert!(matches!(e.kind, Kind::Unsupported(_)), "{e}");
    assert_eq!(e.at, at, "{e}");
}

#[track_caller]
fn invalid(e: ImportError, at: Location) {
    assert!(matches!(e.kind, Kind::Invalid(_)), "{e}");
    assert_eq!(e.at, at, "{e}");
}

const PRIMITIVE: Location = Location::Primitive { mesh: 0, primitive: 0 };

#[test]
fn unsupported_features() {
    unsupported(
        edit(|g| {
            g.set("/buffers/0", "uri", json!("a.bin"));
        }),
        Location::File,
    );
    unsupported(
        edit(|g| {
            g.set("/buffers/0", "uri", json!("data:application/octet-stream;base64,AA=="));
        }),
        Location::File,
    );
    unsupported(
        edit(|g| {
            g.set("/images/0", "uri", json!("a.png"));
        }),
        Location::Image(0),
    );
    unsupported(
        edit(|g| {
            g.set("/images/0", "uri", json!("data:image/png;base64,AA=="));
        }),
        Location::Image(0),
    );
    unsupported(
        edit(|g| {
            g.set("/images/0", "mimeType", json!("image/jpeg"));
        }),
        Location::Image(0),
    );
    unsupported(
        edit(|g| {
            g.set("/images/0", "mimeType", json!("image/webp"));
        }),
        Location::Image(0),
    );
    unsupported(
        edit(|g| {
            g.remove("/images/0", "mimeType");
        }),
        Location::Image(0),
    );
    unsupported(
        edit(|g| {
            g.set("/accessors/0", "sparse", json!({ "count": 1 }));
        }),
        Location::Accessor(0),
    );
    unsupported(
        edit(|g| {
            g.remove("/accessors/0", "bufferView");
        }),
        Location::Accessor(0),
    );
    unsupported(edit(|g| g.json["extensionsRequired"] = json!(["KHR_draco_mesh_compression"])), Location::File);
    for mode in [0, 1, 2, 3, 5, 6] {
        unsupported(
            edit(|g| {
                g.set("/meshes/0/primitives/0", "mode", json!(mode));
            }),
            PRIMITIVE,
        );
    }
    unsupported(
        edit(|g| {
            g.set("/meshes/0/primitives/0", "targets", json!([{ "POSITION": 0 }]));
        }),
        PRIMITIVE,
    );
    // skins are imported; one the file does not have is an error
    invalid(
        edit(|g| {
            g.set("/nodes/1", "skin", json!(0));
        }),
        Location::Node(1),
    );
    unsupported(
        edit(|g| {
            g.set("/materials/0", "alphaMode", json!("BLEND"));
        }),
        Location::Material(0),
    );
    unsupported(
        edit(|g| {
            g.push("buffers", json!({ "byteLength": 4 }));
        }),
        Location::File,
    );
    unsupported(
        edit(|g| {
            g.set("/asset", "version", json!("1.0"));
        }),
        Location::File,
    );
    unsupported(
        edit(|g| {
            g.remove("/textures/0", "source");
        }),
        Location::File,
    );
}

#[test]
fn bad_references_and_bounds() {
    let huge = [json!(u64::MAX), json!(1u64 << 32), json!(4_000_000_000u32), json!(-1), json!(1.5), json!("0"), json!(null)];
    let fields = [
        "/accessors/0/bufferView",
        "/accessors/0/count",
        "/accessors/0/componentType",
        "/bufferViews/0/buffer",
        "/bufferViews/0/byteOffset",
        "/bufferViews/0/byteLength",
        "/buffers/0/byteLength",
        "/meshes/0/primitives/0/indices",
        "/meshes/0/primitives/0/material",
        "/meshes/0/primitives/0/attributes/POSITION",
        "/meshes/0/primitives/0/attributes/NORMAL",
        "/nodes/1/mesh",
        "/nodes/0/children/0",
        "/scenes/0/nodes/0",
        "/scene",
        "/textures/0/source",
        "/textures/0/sampler",
        "/images/0/bufferView",
        "/materials/0/pbrMetallicRoughness/baseColorTexture/index",
    ];
    for field in fields {
        for value in &huge {
            let mut glb = Glb::test();
            *glb.at(field) = value.clone();
            // any error will do; what matters is that there is one and no panic
            rejected(&glb);
        }
    }
    let accessor = Location::Accessor(0);
    invalid(edit(|g| *g.at("/accessors/0/count") = json!(0)), accessor);
    invalid(edit(|g| *g.at("/accessors/0/count") = json!(25)), accessor);
    invalid(
        edit(|g| {
            g.set("/accessors/0", "byteOffset", json!(4));
        }),
        accessor,
    );
    invalid(
        edit(|g| {
            g.set("/accessors/0", "byteOffset", json!(u64::MAX - 3));
        }),
        accessor,
    );
    invalid(
        edit(|g| {
            g.set("/accessors/0", "byteOffset", json!(2));
        }),
        accessor,
    );
    invalid(
        edit(|g| {
            g.set("/bufferViews/0", "byteStride", json!(8));
        }),
        accessor,
    );
    invalid(
        edit(|g| {
            g.set("/bufferViews/0", "byteStride", json!(256));
        }),
        Location::BufferView(0),
    );
    invalid(edit(|g| *g.at("/bufferViews/0/byteLength") = json!(1_000_000)), Location::BufferView(0));
    invalid(edit(|g| *g.at("/buffers/0/byteLength") = json!(1_000_000)), Location::File);
    invalid(
        edit(|g| {
            g.remove("/accessors/0", "min");
        }),
        PRIMITIVE,
    );
}

#[test]
fn bad_geometry() {
    // accessors 0 to 4 are the cube's position, normal, uv, tangent and indices
    let attribute = |index: usize, value: [u8; 4]| {
        edit(move |g| {
            let view = g.json["accessors"][index]["bufferView"].as_u64().unwrap();
            let at = g.json["bufferViews"][view as usize]["byteOffset"].as_u64().unwrap() as usize;
            g.bin[at..at + 4].copy_from_slice(&value);
        })
    };
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e30] {
        for accessor in 0..4 {
            invalid(attribute(accessor, bad.to_le_bytes()), Location::Accessor(accessor as u32));
        }
    }
    invalid(attribute(4, [24, 0, 0, 0]), Location::Accessor(4));
    invalid(attribute(4, [0xff; 4]), Location::Accessor(4));
    // float indices, signed uvs, scalar positions: what makes the `gltf` readers panic
    unsupported(
        edit(|g| *g.at("/accessors/4") = json!({ "bufferView": 4, "componentType": 5126, "count": 12, "type": "SCALAR" })),
        Location::Accessor(4),
    );
    unsupported(edit(|g| *g.at("/accessors/2/componentType") = json!(5122)), Location::Accessor(2));
    unsupported(edit(|g| *g.at("/accessors/0/type") = json!("SCALAR")), Location::Accessor(0));
    // integer uvs that are not normalized
    unsupported(edit(|g| *g.at("/accessors/2/componentType") = json!(5123)), Location::Accessor(2));
    invalid(edit(|g| *g.at("/accessors/1/count") = json!(23)), PRIMITIVE);
    invalid(edit(|g| *g.at("/accessors/4/count") = json!(35)), PRIMITIVE);
    invalid(
        edit(|g| {
            g.remove("/meshes/0/primitives/0/attributes", "POSITION");
        }),
        PRIMITIVE,
    );
    invalid(edit(|g| *g.at("/meshes/0/primitives") = json!([])), Location::File);
}

#[test]
fn bad_node_graphs_and_transforms() {
    // nodes: 0 has 1 and 2, 2 has 3
    let cycle = edit(|g| {
        g.json["nodes"][0]["children"] = json!([1]);
        g.json["nodes"][3]["children"] = json!([2]);
    });
    assert!(matches!(cycle.kind, Kind::Invalid(ref m) if m.contains("cycle")), "{cycle}");
    let own_child = edit(|g| g.json["nodes"][0]["children"] = json!([0, 1, 2]));
    assert!(matches!(own_child.kind, Kind::Invalid(ref m) if m.contains("cycle")), "{own_child}");
    invalid(edit(|g| g.json["nodes"][1]["children"] = json!([3])), Location::Node(3));
    invalid(edit(|g| g.json["nodes"][0]["children"] = json!([1, 1])), Location::Node(1));
    invalid(edit(|g| g.json["scenes"][0]["nodes"] = json!([1])), Location::Node(1));
    invalid(edit(|g| *g.at("/nodes/1/matrix/3") = json!(1)), Location::Node(1));
    invalid(edit(|g| *g.at("/nodes/1/matrix/0") = json!(1e30)), Location::Node(1));
    invalid(edit(|g| *g.at("/nodes/1") = json!({ "mesh": 0, "rotation": [0, 0, 0, 0] })), Location::Node(1));
    // each factor is in range, the product down the tree is not
    invalid(
        edit(|g| {
            *g.at("/nodes/2/matrix/0") = json!(1e8);
            *g.at("/nodes/3/matrix/0") = json!(1e8);
        }),
        Location::Node(3),
    );

    let mut chain = triangle();
    chain.json["nodes"] = (0..65).map(|i| if i < 64 { json!({ "children": [i + 1] }) } else { json!({ "mesh": 0 }) }).collect();
    assert!(matches!(rejected(&chain).kind, Kind::Limit { what: "node depth", value: 65, limit: 64 }));
    let limits = ImportLimits { node_depth: 65, ..ImportLimits::untrusted() };
    assert!(import_glb(&chain.bytes(), &limits).is_ok());
}

#[test]
fn every_limit() {
    let base = ImportLimits::untrusted();
    let glb = fixtures::test_glb();
    let of = |limits: ImportLimits| match error(&glb, &limits).kind {
        Kind::Limit { what, .. } => what,
        other => panic!("{other}"),
    };
    assert_eq!(of(ImportLimits { glb_bytes: 100, ..base }), "GLB bytes");
    assert_eq!(of(ImportLimits { json_bytes: 100, ..base }), "JSON bytes");
    assert_eq!(of(ImportLimits { json_depth: 2, ..base }), "JSON nesting");
    assert_eq!(of(ImportLimits { nodes: 3, ..base }), "nodes");
    assert_eq!(of(ImportLimits { node_depth: 2, ..base }), "node depth");
    assert_eq!(of(ImportLimits { primitives: 1, ..base }), "meshes");
    assert_eq!(of(ImportLimits { parts: 2, ..base }), "parts");
    assert_eq!(of(ImportLimits { accessors: 3, ..base }), "accessors");
    assert_eq!(of(ImportLimits { buffer_views: 3, ..base }), "bufferViews");
    assert_eq!(of(ImportLimits { vertices: 100, ..base }), "vertices");
    assert_eq!(of(ImportLimits { indices: 100, vertices: 100, ..base }), "accessor count");
    assert_eq!(of(ImportLimits { indices: 500, ..base }), "indices");
    assert_eq!(of(ImportLimits { materials: 1, ..base }), "materials");
    assert_eq!(of(ImportLimits { images: 0, ..base }), "images");
    assert_eq!(of(ImportLimits { image_dimension: 4, ..base }), "image dimension");
    assert_eq!(of(ImportLimits { decoded_image_bytes: 255, ..base }), "decoded image bytes");
    assert_eq!(of(ImportLimits { model_bytes: 1000, ..base }), "model bytes");
}

#[test]
fn shared_accessors_cannot_expand_past_the_limits() {
    // one mesh with many primitives over the same accessor, instanced by many nodes
    let mut glb = triangle();
    let primitive = glb.json["meshes"][0]["primitives"][0].clone();
    glb.json["meshes"][0]["primitives"] = (0..1000).map(|_| primitive.clone()).collect();
    let limits = ImportLimits { vertices: 2000, ..ImportLimits::untrusted() };
    assert!(matches!(error(&glb.bytes(), &limits).kind, Kind::Limit { what: "vertices", .. }));
    glb.json["nodes"] = (0..100).map(|_| json!({ "mesh": 0 })).collect();
    glb.json["scenes"][0]["nodes"] = (0..100).collect();
    assert!(matches!(rejected(&glb).kind, Kind::Limit { what: "parts", .. }));
}

/// A PNG whose header says `w` by `h` but which holds the pixels of an 8x8 image.
fn lying_png(w: u32, h: u32) -> Vec<u8> {
    let mut png = fixtures::png(&fixtures::test_image());
    png[16..20].copy_from_slice(&w.to_be_bytes());
    png[20..24].copy_from_slice(&h.to_be_bytes());
    let mut crc = !0u32;
    for &b in &png[12..29] {
        crc = (0..8).fold(crc ^ u32::from(b), |c, _| (c >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(c & 1)));
    }
    png[29..33].copy_from_slice(&(!crc).to_be_bytes());
    png
}

fn with_image(png: &[u8]) -> ImportError {
    edit(|g| {
        let view = g.view(png, None);
        g.set("/images/0", "bufferView", json!(view));
    })
}

#[test]
fn bad_images() {
    let at = Location::Image(0);
    for (w, h) in [(2049, 1), (1, 2049), (60_000, 60_000), (u32::MAX, u32::MAX)] {
        let e = with_image(&lying_png(w, h));
        assert!(matches!(e.kind, Kind::Limit { what: "image dimension", .. }), "{e}");
        assert_eq!(e.at, at);
    }
    // the header promises less and more than the data inflates to: core stops at the header's size
    for (w, h) in [(1, 1), (64, 64), (0, 8)] {
        let e = with_image(&lying_png(w, h));
        assert!(matches!(e.kind, Kind::Image(_)), "{e}");
    }
    for bytes in [&b"\xff\xd8\xff"[..], b"\x89PNG\r\n\x1a\n", b"x"] {
        assert!(matches!(with_image(bytes).kind, Kind::Image(_)));
    }
    // the sum over images is checked before any of them is decoded
    let mut glb = Glb::test();
    let big = fixtures::png(&Image::solid(2048, 1100, [1, 2, 3, 4]));
    let view = glb.view(&big, None);
    for slot in ["metallicRoughnessTexture", "baseColorTexture"] {
        let image = glb.push("images", json!({ "bufferView": view, "mimeType": "image/png" }));
        let texture = glb.push("textures", json!({ "source": image }));
        glb.set("/materials/1/pbrMetallicRoughness", slot, json!({ "index": texture }));
    }
    let limits = ImportLimits { glb_bytes: 64 << 20, decoded_image_bytes: 16 << 20, ..ImportLimits::untrusted() };
    assert!(matches!(error(&glb.bytes(), &limits).kind, Kind::Limit { what: "decoded image bytes", .. }));
}

#[test]
fn bad_containers_and_json() {
    let limits = ImportLimits::untrusted();
    let good = fixtures::test_glb();
    let container = |bytes: &[u8]| assert!(matches!(error(bytes, &limits).kind, Kind::Container(_)));
    container(b"");
    container(b"glTF");
    container(&good[..12]);
    for (at, value) in [(0, 0), (4, 1), (8, 0), (8, u32::MAX), (12, 3), (12, u32::MAX - 3), (16, 0)] {
        let mut bad = good.clone();
        bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
        container(&bad);
    }
    // a second BIN chunk
    let mut bad = good.clone();
    bad.extend([0, 0, 0, 0]);
    bad.extend(b"BIN\0");
    let len = bad.len() as u32;
    bad[8..12].copy_from_slice(&len.to_le_bytes());
    container(&bad);

    let json = |text: &str| error(&fixtures::glb_container(text, &[]), &limits).kind;
    assert!(matches!(json("{"), Kind::Json(_)));
    assert!(matches!(json("{\"asset\":{\"version\":\"2.0\"},\"a\":1e999}"), Kind::Json(_)));
    assert!(matches!(json("[]"), Kind::Invalid(_)));
    assert!(matches!(json(&"[".repeat(100_000)), Kind::Limit { what: "JSON nesting", .. }));
    let deep = format!("{{\"a\":{}{}}}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(matches!(json(&deep), Kind::Limit { what: "JSON nesting", .. }));
    // brackets in strings are not nesting
    let strings = format!("{{\"asset\":{{\"version\":\"2.0\"}},\"a\":\"\\\"{}\"}}", "[".repeat(1000));
    assert!(import_glb(&fixtures::glb_container(&strings, &[]), &limits).is_ok());
}

#[test]
fn every_truncation_is_an_error() {
    let glb = fixtures::test_glb();
    let limits = ImportLimits::untrusted();
    for len in 0..glb.len() {
        assert!(import_glb(&glb[..len], &limits).is_err(), "{len}");
        // and with a header that agrees with the shorter length
        if len >= 12 {
            let mut cut = glb[..len].to_vec();
            cut[8..12].copy_from_slice(&(len as u32).to_le_bytes());
            let _ = import_glb(&cut, &limits);
        }
    }
    // the small triangle, cut inside its chunks with consistent chunk lengths
    let glb = triangle();
    for len in 0..glb.bin.len() {
        let cut = Glb { json: glb.json.clone(), bin: glb.bin[..len].to_vec() };
        let _ = import_glb(&cut.bytes(), &limits);
    }
    let png = fixtures::png(&fixtures::test_image());
    for len in 0..png.len() {
        with_image(&png[..len.max(1)]);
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

const NUMBERS: [i64; 18] = [0, 1, 2, 3, 4, 5, 8, 12, 24, 36, 255, 5121, 5126, 65536, 1 << 31, u32::MAX as i64, i64::MAX, -1];
const STRINGS: [&str; 8] = ["SCALAR", "VEC2", "VEC3", "VEC4", "MAT4", "BLEND", "image/jpeg", "KHR_materials_unlit"];
const KEYS: [&str; 14] = [
    "byteOffset",
    "byteStride",
    "count",
    "sparse",
    "children",
    "mesh",
    "indices",
    "material",
    "sampler",
    "normalized",
    "mode",
    "source",
    "extensions",
    "matrix",
];

fn mutate(value: &mut Value, random: &mut Random) {
    match value {
        Value::Object(map) => {
            if random.below(12) == 0 {
                map.insert(KEYS[random.below(KEYS.len())].into(), json!(NUMBERS[random.below(NUMBERS.len())]));
                return;
            }
            let Some(key) = map.keys().nth(random.below(map.len())).cloned() else { return };
            if random.below(20) == 0 {
                map.remove(&key);
            } else if let Some(child) = map.get_mut(&key) {
                mutate(child, random);
            }
        }
        Value::Array(items) => {
            let at = random.below(items.len());
            match random.below(12) {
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
    let cases = if cfg!(target_arch = "wasm32") { 2_000 } else { 20_000 };
    let limits = ImportLimits::untrusted();
    let seed = {
        let mut glb = Glb::test();
        glb.set("/materials/0", "normalTexture", json!({ "index": 0 }));
        let view = glb.view(&floats(&[1.0; 6]), None);
        let uv = glb.accessor(view, 0, 5126, 3, "VEC2");
        glb.push("meshes", json!({ "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_1": uv } }] }));
        glb
    };
    let bytes = seed.bytes();
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut accepted = 0;
    for _ in 0..cases {
        let mut glb = seed.clone();
        for _ in 0..=random.below(3) {
            mutate(&mut glb.json, &mut random);
        }
        accepted += u32::from(import_glb(&glb.bytes(), &limits).is_ok());
        // and damage to the bytes themselves
        let mut damaged = bytes.clone();
        for _ in 0..=random.below(8) {
            let at = random.below(damaged.len());
            damaged[at] = [0, 1, 0x7f, 0x80, 0xff, damaged[at] ^ 1][random.below(6)];
        }
        accepted += u32::from(import_glb(&damaged, &limits).is_ok());
    }
    // the mutations reach past the first check
    assert!(accepted > cases / 20, "{accepted}");
}
