//! Procedural test content, shared by the crate's tests (importer, preparation, GPU) and usable
//! by examples, so that no binary fixture is committed. [`test_model`] and [`test_glb`] are the
//! same model in decoded and in file form.
//!
//! [`write_glb`] and the helpers panic on input they cannot express; they are not for untrusted
//! data.

use std::sync::Arc;

use efeengine_core::glam::{Mat4, Quat, Vec3};
use efeengine_core::render::Image;
use serde_json::{Value, json};

use crate::contract::{
    Geometry, MaterialAsset, ModelAsset, ModelNode, ModelPart, Rig, Sampler, Sphere, TexFilter, TextureRef, Vertex, Wrap,
};

mod character;
mod rig;
pub use character::{chain, character};

fn geometry(vertices: Vec<Vertex>, indices: Vec<u32>) -> Geometry {
    let bounds = Sphere::of(&vertices);
    Geometry { vertices, indices, bounds, skin: Vec::new() }
}

/// A unit cube around the origin: 24 vertices, each face with the whole image upright on it.
pub fn cube() -> Geometry {
    // (normal, tangent); image-up is their cross product, so the handedness is +1
    let faces = [
        (Vec3::Z, Vec3::X),
        (Vec3::NEG_Z, Vec3::NEG_X),
        (Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_X, Vec3::Z),
        (Vec3::Y, Vec3::X),
        (Vec3::NEG_Y, Vec3::X),
    ];
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (n, t) in faces {
        let up = n.cross(t);
        let first = vertices.len() as u32;
        // bottom left, bottom right, top right, top left
        for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            vertices.push(Vertex {
                position: ((n + t * x + up * y) * 0.5).to_array(),
                normal: n.to_array(),
                uv: [f32::midpoint(x, 1.0), f32::midpoint(1.0, -y)],
                tangent: t.extend(1.0).to_array(),
            });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
    }
    geometry(vertices, indices)
}

/// A sphere of radius 0.5: `segments` around the y axis (at least 3), `rings` from pole to pole
/// (at least 2). u = 0 is at +Z and grows to the right seen from outside, v = 0 is the north pole.
pub fn sphere(segments: u32, rings: u32) -> Geometry {
    let (segments, rings) = (segments.max(3), rings.max(2));
    let mut vertices = Vec::new();
    for i in 0..=rings {
        let v = i as f32 / rings as f32;
        let (sin_t, cos_t) = (v * std::f32::consts::PI).sin_cos();
        for j in 0..=segments {
            let u = j as f32 / segments as f32;
            let (sin_p, cos_p) = (u * std::f32::consts::TAU).sin_cos();
            let n = Vec3::new(sin_t * sin_p, cos_t, sin_t * cos_p);
            vertices.push(Vertex { position: (n * 0.5).to_array(), normal: n.to_array(), uv: [u, v], tangent: [cos_p, 0.0, -sin_p, 1.0] });
        }
    }
    let mut indices = Vec::new();
    for i in 0..rings {
        for j in 0..segments {
            let a = i * (segments + 1) + j;
            let b = a + segments + 1;
            // the triangles that touch a pole with two corners are empty
            if i != rings - 1 {
                indices.extend([a, b, b + 1]);
            }
            if i != 0 {
                indices.extend([a, b + 1, a + 1]);
            }
        }
    }
    geometry(vertices, indices)
}

/// 8x8 and different under every flip and rotation: red top left, green top right, blue bottom
/// left, white bottom right, and one black texel at (1, 0).
pub fn test_image() -> Image {
    let mut rgba = Vec::with_capacity(8 * 8 * 4);
    for y in 0..8 {
        for x in 0..8 {
            rgba.extend_from_slice(match (x, y) {
                (1, 0) => &[0, 0, 0, 255],
                (0..4, 0..4) => &[255, 0, 0, 255],
                (_, 0..4) => &[0, 255, 0, 255],
                (0..4, _) => &[0, 0, 255, 255],
                _ => &[255, 255, 255, 255],
            });
        }
    }
    Image::new(8, 8, rgba).expect("8 * 8 * 4 bytes")
}

/// Two geometries, two materials, one image, four nodes: a root with a textured cube on the
/// left (node 1), a metallic sphere on the right (node 2) and, as a child of the sphere, a half
/// size second use of the cube above it (node 3).
pub fn test_model() -> ModelAsset {
    let node = |parent, scale: f32, position: Vec3| ModelNode {
        parent,
        local: Mat4::from_scale_rotation_translation(Vec3::splat(scale), Quat::IDENTITY, position).to_cols_array_2d(),
    };
    let nearest = Sampler { wrap_u: Wrap::Repeat, wrap_v: Wrap::Repeat, mag: TexFilter::Nearest, min: TexFilter::Nearest };
    ModelAsset {
        geometries: vec![cube(), sphere(16, 8)],
        nodes: vec![
            node(None, 1.0, Vec3::ZERO),
            node(Some(0), 1.0, Vec3::new(-0.75, 0.0, 0.0)),
            node(Some(0), 1.0, Vec3::new(0.75, 0.0, 0.0)),
            node(Some(2), 0.5, Vec3::new(0.0, 0.75, 0.0)),
        ],
        node_names: Vec::new(),
        parts: vec![
            ModelPart { node: 1, geometry: 0, material: 0 },
            ModelPart { node: 2, geometry: 1, material: 1 },
            ModelPart { node: 3, geometry: 0, material: 0 },
        ],
        materials: vec![
            MaterialAsset {
                metallic: 0.0,
                roughness: 0.5,
                base_image: Some(TextureRef { image: 0, sampler: nearest }),
                ..MaterialAsset::default()
            },
            MaterialAsset { base_color: [0.2, 0.6, 1.0, 1.0], roughness: 0.3, ..MaterialAsset::default() },
        ],
        images: vec![Arc::new(test_image())],
        rig: Rig::default(),
    }
}

/// [`test_model`] as a binary glTF file.
pub fn test_glb() -> Vec<u8> {
    write_glb(&test_model())
}

/// A GLB container around a JSON document and a binary buffer (left out when empty). Nothing is
/// checked, so tests can make broken files with it.
pub fn glb_container(json: &str, bin: &[u8]) -> Vec<u8> {
    let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8], pad: u8| {
        let len = data.len().next_multiple_of(4);
        out.extend((len as u32).to_le_bytes());
        out.extend(kind);
        out.extend(data);
        out.resize(out.len() + len - data.len(), pad);
    };
    let mut out = b"glTF\x02\0\0\0\0\0\0\0".to_vec();
    chunk(&mut out, b"JSON", json.as_bytes(), b' ');
    if !bin.is_empty() {
        chunk(&mut out, b"BIN\0", bin, 0);
    }
    let total = out.len() as u32;
    out[8..12].copy_from_slice(&total.to_le_bytes());
    out
}

#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Buffer {
    fn view(&mut self, data: &[u8]) -> usize {
        self.bytes.resize(self.bytes.len().next_multiple_of(4), 0);
        self.views.push(json!({ "buffer": 0, "byteOffset": self.bytes.len(), "byteLength": data.len() }));
        self.bytes.extend(data);
        self.views.len() - 1
    }

    fn accessor(&mut self, data: &[u8], component: u32, count: usize, kind: &str) -> usize {
        let view = self.view(data);
        self.accessors.push(json!({ "bufferView": view, "componentType": component, "count": count, "type": kind }));
        self.accessors.len() - 1
    }

    fn floats<const N: usize>(&mut self, items: impl Iterator<Item = [f32; N]>, kind: &str) -> usize {
        let mut bytes = Vec::new();
        let mut count = 0;
        for item in items {
            bytes.extend(item.iter().flat_map(|f| f.to_le_bytes()));
            count += 1;
        }
        self.accessor(&bytes, 5126, count, kind)
    }

    /// The `attributes` and `indices` of a primitive.
    fn geometry(&mut self, g: &Geometry) -> (Value, usize) {
        let position = self.floats(g.vertices.iter().map(|v| v.position), "VEC3");
        let axis = |i: usize| g.vertices.iter().map(move |v| v.position[i]);
        self.accessors[position]["min"] = json!([0, 1, 2].map(|i| axis(i).fold(f32::INFINITY, f32::min)));
        self.accessors[position]["max"] = json!([0, 1, 2].map(|i| axis(i).fold(f32::NEG_INFINITY, f32::max)));
        let normal = self.floats(g.vertices.iter().map(|v| v.normal), "VEC3");
        let uv = self.floats(g.vertices.iter().map(|v| v.uv), "VEC2");
        let mut attributes = json!({ "POSITION": position, "NORMAL": normal, "TEXCOORD_0": uv });
        if g.vertices.iter().any(|v| v.tangent != [0.0; 4]) {
            attributes["TANGENT"] = json!(self.floats(g.vertices.iter().map(|v| v.tangent), "VEC4"));
        }
        if !g.skin.is_empty() {
            rig::attributes(self, &g.skin, &mut attributes);
        }
        let short = u16::try_from(g.vertices.len()).is_ok();
        let bytes: Vec<u8> = if short {
            g.indices.iter().flat_map(|&i| (i as u16).to_le_bytes()).collect()
        } else {
            g.indices.iter().flat_map(|&i| i.to_le_bytes()).collect()
        };
        (attributes, self.accessor(&bytes, if short { 5123 } else { 5125 }, g.indices.len(), "SCALAR"))
    }
}

fn sampler_json(s: Sampler) -> Value {
    let wrap = |w| match w {
        Wrap::Repeat => 10497,
        Wrap::Clamp => 33071,
        Wrap::Mirror => 33648,
    };
    let filter = |f| match f {
        TexFilter::Nearest => 9728,
        TexFilter::Linear => 9729,
    };
    json!({ "wrapS": wrap(s.wrap_u), "wrapT": wrap(s.wrap_v), "magFilter": filter(s.mag), "minFilter": filter(s.min) })
}

/// Encode a model as a small valid `.glb` within the importer's subset. Nodes with the same
/// parts share a glTF mesh, so for the import to give the same model back each geometry has to be
/// used with one material, and geometries and meshes have to appear in node order.
pub fn write_glb(model: &ModelAsset) -> Vec<u8> {
    let mut buffer = Buffer::default();
    let geometries: Vec<(Value, usize)> = model.geometries.iter().map(|g| buffer.geometry(g)).collect();

    let mut meshes: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut nodes: Vec<Value> = model
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let mut out = json!({ "matrix": node.local.as_flattened() });
            if let Some(name) = model.node_names.get(i).filter(|n| !n.is_empty()) {
                out["name"] = json!(name);
            }
            let children: Vec<usize> = (0..model.nodes.len()).filter(|&c| model.nodes[c].parent == Some(i as u32)).collect();
            if !children.is_empty() {
                out["children"] = json!(children);
            }
            let parts: Vec<(u32, u32)> = model.parts.iter().filter(|p| p.node == i as u32).map(|p| (p.geometry, p.material)).collect();
            if !parts.is_empty() {
                let mesh = meshes.iter().position(|m| *m == parts).unwrap_or_else(|| {
                    meshes.push(parts);
                    meshes.len() - 1
                });
                out["mesh"] = json!(mesh);
            }
            out
        })
        .collect();
    let meshes: Vec<Value> = meshes
        .iter()
        .map(|parts| {
            let primitives: Vec<Value> = parts
                .iter()
                .map(|&(g, m)| {
                    let (attributes, indices) = &geometries[g as usize];
                    json!({ "attributes": attributes, "indices": indices, "material": m })
                })
                .collect();
            json!({ "primitives": primitives })
        })
        .collect();

    let mut textures: Vec<TextureRef> = Vec::new();
    let mut texture = |t: TextureRef| {
        let index = textures.iter().position(|x| *x == t).unwrap_or_else(|| {
            textures.push(t);
            textures.len() - 1
        });
        json!({ "index": index })
    };
    let mut unlit = false;
    let materials: Vec<Value> = model
        .materials
        .iter()
        .map(|m| {
            let mut pbr = json!({ "baseColorFactor": m.base_color, "metallicFactor": m.metallic, "roughnessFactor": m.roughness });
            if let Some(t) = m.base_image {
                pbr["baseColorTexture"] = texture(t);
            }
            if let Some(t) = m.mr_image {
                pbr["metallicRoughnessTexture"] = texture(t);
            }
            let mut out = json!({ "pbrMetallicRoughness": pbr, "doubleSided": m.double_sided });
            if let Some(t) = m.normal_image {
                out["normalTexture"] = texture(t);
                out["normalTexture"]["scale"] = json!(m.normal_scale);
            }
            if let Some(cutoff) = m.alpha_cutoff {
                out["alphaMode"] = json!("MASK");
                out["alphaCutoff"] = json!(cutoff);
            } else if m.blend != crate::contract::BlendMode::Opaque {
                out["alphaMode"] = json!("BLEND");
            }
            if m.unlit {
                unlit = true;
                out["extensions"] = json!({ "KHR_materials_unlit": {} });
            }
            out
        })
        .collect();

    let images: Vec<Value> =
        model.images.iter().map(|image| json!({ "bufferView": buffer.view(&png(image)), "mimeType": "image/png" })).collect();
    let roots: Vec<usize> = (0..model.nodes.len()).filter(|&i| model.nodes[i].parent.is_none()).collect();

    let mut rig_json = json!({});
    rig::write(&mut buffer, model, &mut nodes, &mut rig_json);
    let mut doc = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": roots }],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
        "accessors": buffer.accessors,
        "bufferViews": buffer.views,
        "buffers": [{ "byteLength": buffer.bytes.len() }],
    });
    for key in ["skins", "animations"] {
        if let Some(value) = rig_json.get(key) {
            doc[key] = value.clone();
        }
    }
    if !textures.is_empty() {
        doc["samplers"] = textures.iter().map(|t| sampler_json(t.sampler)).collect();
        doc["textures"] = textures.iter().enumerate().map(|(i, t)| json!({ "source": t.image, "sampler": i })).collect();
        doc["images"] = json!(images);
    }
    if unlit {
        doc["extensionsUsed"] = json!(["KHR_materials_unlit"]);
    }
    glb_container(&doc.to_string(), &buffer.bytes)
}

/// A minimal PNG (RGBA8, stored deflate blocks); the engine's encoder is native only.
pub fn png(image: &Image) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |crc, &b| (0..8).fold(crc ^ u32::from(b), |c, _| (c >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(c & 1))))
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    let (w, h) = image.size();
    let mut raw = Vec::new();
    for row in image.rgba8().chunks_exact(w as usize * 4) {
        raw.push(0); // filter: none
        raw.extend(row);
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(usize::from(u16::MAX)).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        zlib.extend(len.to_le_bytes());
        zlib.extend((!len).to_le_bytes());
        zlib.extend(block);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &x| {
        let a = (a + u32::from(x)) % 65521;
        (a, (b + a) % 65521)
    });
    zlib.extend(((b << 16) | a).to_be_bytes());

    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = [w.to_be_bytes(), h.to_be_bytes()].concat();
    header.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}
