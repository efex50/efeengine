//! Node transforms.

use efeengine_core::glam::{Mat4, Quat, Vec3};

use super::check::SceneNode;
use super::limits::{Result, invalid};
use crate::contract::{Location, ModelNode};

const MAX_ENTRY: f32 = 1e12;
pub(super) const NAME_CHARS: usize = 128;

fn bounded(m: &Mat4) -> bool {
    m.to_cols_array().iter().all(|v| v.is_finite() && v.abs() <= MAX_ENTRY)
}

pub(super) fn nodes(document: &gltf::Document, planned: &[SceneNode]) -> Result<Vec<ModelNode>> {
    let file: Vec<_> = document.nodes().collect();
    let mut out: Vec<ModelNode> = Vec::with_capacity(planned.len());
    let mut globals: Vec<Mat4> = Vec::with_capacity(planned.len());
    for node in planned {
        let at = Location::Node(node.source as u32);
        let source = file.get(node.source).ok_or_else(|| invalid(at, "node index is out of range"))?;
        let local = match source.transform() {
            gltf::scene::Transform::Matrix { matrix } => {
                let m = Mat4::from_cols_array_2d(&matrix);
                if !m.row(3).abs_diff_eq(efeengine_core::glam::Vec4::W, 1e-5) {
                    return Err(invalid(at, "matrix is not affine"));
                }
                m
            }
            gltf::scene::Transform::Decomposed { translation, rotation, scale } => {
                let rotation = Quat::from_array(rotation);
                let length = rotation.length();
                if !(length.is_finite() && length > 1e-6) {
                    return Err(invalid(at, "rotation is not a quaternion"));
                }
                Mat4::from_scale_rotation_translation(Vec3::from_array(scale), rotation * length.recip(), Vec3::from_array(translation))
            }
        };
        let global = node.parent.and_then(|p| globals.get(p as usize)).map_or(local, |parent| *parent * local);
        if !bounded(&local) || !bounded(&global) {
            return Err(invalid(at, "transform is not finite or too large"));
        }
        globals.push(global);
        out.push(ModelNode { parent: node.parent, local: local.to_cols_array_2d() });
    }
    Ok(out)
}
