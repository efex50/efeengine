//! Building glTF files for the importer's tests: take [`fixtures::test_glb`] or an empty document
//! and change the JSON.

#![allow(dead_code)] // each test binary uses a part

use efeengine_render3d::fixtures;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Glb {
    pub json: Value,
    pub bin: Vec<u8>,
}

impl Glb {
    pub fn parse(bytes: &[u8]) -> Glb {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let json_len = word(12);
        let json = serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
        let bin = 20 + json_len;
        let bin = if bin < bytes.len() { bytes[bin + 8..bin + 8 + word(bin)].to_vec() } else { Vec::new() };
        Glb { json, bin }
    }

    /// The fixture model.
    pub fn test() -> Glb {
        Glb::parse(&fixtures::test_glb())
    }

    pub fn bytes(&self) -> Vec<u8> {
        fixtures::glb_container(&self.json.to_string(), &self.bin)
    }

    /// The element at a JSON pointer.
    pub fn at(&mut self, pointer: &str) -> &mut Value {
        self.json.pointer_mut(pointer).unwrap_or_else(|| panic!("no {pointer}"))
    }

    pub fn set(&mut self, pointer: &str, key: &str, value: Value) -> &mut Self {
        self.at(pointer).as_object_mut().unwrap().insert(key.to_owned(), value);
        self
    }

    pub fn remove(&mut self, pointer: &str, key: &str) -> &mut Self {
        self.at(pointer).as_object_mut().unwrap().remove(key);
        self
    }

    pub fn push(&mut self, key: &str, value: Value) -> usize {
        let root = self.json.as_object_mut().unwrap();
        let list = root.entry(key).or_insert_with(|| json!([])).as_array_mut().unwrap();
        list.push(value);
        list.len() - 1
    }

    /// A new buffer view holding `data`.
    pub fn view(&mut self, data: &[u8], stride: Option<u32>) -> usize {
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        let mut view = json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": data.len() });
        if let Some(stride) = stride {
            view["byteStride"] = json!(stride);
        }
        self.bin.extend(data);
        let len = self.bin.len().next_multiple_of(4);
        self.json["buffers"] = json!([{ "byteLength": len }]);
        self.push("bufferViews", view)
    }

    pub fn accessor(&mut self, view: usize, offset: usize, component: u32, count: usize, kind: &str) -> usize {
        self.push(
            "accessors",
            json!({ "bufferView": view, "byteOffset": offset, "componentType": component, "count": count, "type": kind }),
        )
    }
}

pub fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// One node, one mesh, one primitive with three positions and nothing else.
pub fn triangle() -> Glb {
    let mut glb = Glb { json: json!({ "asset": { "version": "2.0" } }), bin: Vec::new() };
    let view = glb.view(&floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]), None);
    let position = glb.accessor(view, 0, 5126, 3, "VEC3");
    glb.json["accessors"][position]["min"] = json!([0, 0, 0]);
    glb.json["accessors"][position]["max"] = json!([1, 1, 0]);
    glb.push("meshes", json!({ "primitives": [{ "attributes": { "POSITION": position } }] }));
    glb.push("nodes", json!({ "mesh": 0 }));
    glb.push("scenes", json!({ "nodes": [0] }));
    glb
}
