//! The skins and animations of [`write_glb`](super::write_glb).

use serde_json::{Value, json};

use super::Buffer;
use crate::contract::{ChannelValues, Interpolation, ModelAsset, SkinVertex};

/// `JOINTS_0` and `WEIGHTS_0`.
pub(super) fn attributes(buffer: &mut Buffer, skin: &[SkinVertex], attributes: &mut Value) {
    let joints: Vec<u8> = skin.iter().flat_map(|v| v.joints.map(|j| j as u8)).collect();
    attributes["JOINTS_0"] = json!(buffer.accessor(&joints, 5121, skin.len(), "VEC4"));
    attributes["WEIGHTS_0"] = json!(buffer.floats(skin.iter().map(|v| v.weights), "VEC4"));
}

/// Put skins, animations and the transforms of the animated nodes into `nodes` and `doc`.
pub(super) fn write(buffer: &mut Buffer, model: &ModelAsset, nodes: &mut [Value], doc: &mut Value) {
    let rig = &model.rig;
    for &(node, skin) in &rig.skinned_nodes {
        nodes[node as usize]["skin"] = json!(skin);
    }
    // an animated node has to be given by its parts
    for target in &rig.targets {
        if let Some(node) = nodes[target.node as usize].as_object_mut() {
            node.remove("matrix");
            node.insert("translation".into(), json!(target.rest.translation));
            node.insert("rotation".into(), json!(target.rest.rotation));
            node.insert("scale".into(), json!(target.rest.scale));
        }
    }
    let skins: Vec<Value> = rig
        .skins
        .iter()
        .map(|skin| {
            let matrices = buffer.floats(
                skin.inverse_bind.iter().map(|m| {
                    let mut flat = [0.0; 16];
                    flat.copy_from_slice(m.as_flattened());
                    flat
                }),
                "MAT4",
            );
            json!({ "joints": skin.joints, "inverseBindMatrices": matrices })
        })
        .collect();
    let animations: Vec<Value> = rig
        .clips
        .iter()
        .map(|clip| {
            let (mut samplers, mut channels) = (Vec::new(), Vec::new());
            for channel in &clip.channels {
                let input = buffer.floats(channel.times.iter().map(|&t| [t]), "SCALAR");
                let (path, output) = match &channel.values {
                    ChannelValues::Translation(v) => ("translation", buffer.floats(v.iter().copied(), "VEC3")),
                    ChannelValues::Scale(v) => ("scale", buffer.floats(v.iter().copied(), "VEC3")),
                    ChannelValues::Rotation(v) => ("rotation", buffer.floats(v.iter().copied(), "VEC4")),
                };
                let interpolation = match channel.interpolation {
                    Interpolation::Step => "STEP",
                    Interpolation::Linear => "LINEAR",
                    Interpolation::CubicSpline => "CUBICSPLINE",
                };
                channels.push(json!({
                    "sampler": samplers.len(),
                    "target": { "node": rig.targets[channel.target as usize].node, "path": path },
                }));
                samplers.push(json!({ "input": input, "output": output, "interpolation": interpolation }));
            }
            json!({ "name": clip.name, "samplers": samplers, "channels": channels })
        })
        .collect();
    if !skins.is_empty() {
        doc["skins"] = json!(skins);
    }
    if !animations.is_empty() {
        doc["animations"] = json!(animations);
    }
}
