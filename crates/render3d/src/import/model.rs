//! Validation and preparation of a [`ModelAsset`] built in code, applying the same checks,
//! limits and tangent generation as the GLB importer.

use std::collections::BTreeSet;

use efeengine_core::glam::{Mat4, Vec3, Vec4};

use super::accessors::{MAX_COORDINATE, MAX_UV, unit};
use super::check::Warnings;
use super::limits::{Result, invalid, limit};
use super::nodes::NAME_CHARS;
use super::{model_bytes, strip_normal_maps, tangents};
use crate::contract::{
    ChannelValues, Geometry, ImportLimits, ImportedModel, Interpolation, Location, MAX_JOINTS, MaterialAsset, ModelAsset, ModelNode,
    ModelPart, Rig, Skin, Sphere, Target, TextureRef, Trs,
};

const MAX_MATRIX_ENTRY: f32 = 1e12;
const MAX_RIG_VALUE: f32 = 1e9;
const MAX_TIME: f32 = 1e7;
const MAX_WEIGHT: f32 = 1e6;

fn bounded_slice(values: &[f32], max: f32) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= max)
}

fn bounded_mat4(m: &Mat4, max: f32) -> bool {
    m.to_cols_array().iter().all(|v| v.is_finite() && v.abs() <= max)
}

fn factor(v: f32, at: Location) -> Result<f32> {
    if v.is_finite() { Ok(v.clamp(0.0, 1.0)) } else { Err(invalid(at, "factor is not finite")) }
}

fn unit_quat(q: [f32; 4], at: Location) -> Result<[f32; 4]> {
    let q = efeengine_core::glam::Quat::from_array(q);
    let length = q.length();
    if !(length.is_finite() && length > 1e-6) {
        return Err(invalid(at, "rotation is not a quaternion"));
    }
    Ok(if (length * length - 1.0).abs() <= 1e-6 { q.to_array() } else { (q * length.recip()).to_array() })
}

fn as_u32(i: usize, at: Location, what: &str) -> Result<u32> {
    u32::try_from(i).map_err(|_| invalid(at, format!("{what} does not fit")))
}

/// Validate and normalize a [`ModelAsset`] built in code against `limits`.
///
/// Mirrors the checks, limits and warnings of [`import_glb`](super::import_glb), computes
/// bounding spheres, generates tangents for normal-mapped geometries that lack explicit tangents
/// (never replacing explicit tangents), and strips normal maps from geometries that still have no
/// usable tangents.
pub fn validate_model(mut model: ModelAsset, limits: &ImportLimits) -> Result<ImportedModel> {
    let mut warnings = Warnings::default();

    limit(Location::File, "nodes", model.nodes.len() as u64, u64::from(limits.nodes))?;
    limit(Location::File, "primitives", model.geometries.len() as u64, u64::from(limits.primitives))?;
    limit(Location::File, "parts", model.parts.len() as u64, u64::from(limits.parts))?;
    limit(Location::File, "materials", model.materials.len() as u64, u64::from(limits.materials))?;
    limit(Location::File, "images", model.images.len() as u64, u64::from(limits.images))?;
    limit(Location::File, "skins", model.rig.skins.len() as u64, u64::from(limits.skins))?;
    limit(Location::File, "clips", model.rig.clips.len() as u64, u64::from(limits.clips))?;

    validate_images(&model, limits)?;
    validate_materials(&mut model.materials, model.images.len())?;
    validate_nodes(&model.nodes, limits)?;
    validate_node_names(&mut model.node_names, model.nodes.len())?;
    validate_parts(&model.parts, model.nodes.len(), model.geometries.len(), model.materials.len())?;

    let joint_counts =
        validate_skins_and_binding(&mut model.rig, &model.parts, &model.geometries, model.nodes.len(), limits, &mut warnings)?;
    let mut has_tangents = validate_geometries(&mut model.geometries, &joint_counts, limits, &mut warnings)?;
    validate_targets_and_clips(&mut model.rig, model.nodes.len(), limits, &mut warnings)?;

    resolve_tangents_and_materials(&mut model, &mut has_tangents, &mut warnings)?;
    limit(Location::File, "model bytes", model_bytes(&model), limits.model_bytes)?;
    Ok(ImportedModel { model, warnings: warnings.list })
}

fn validate_images(model: &ModelAsset, limits: &ImportLimits) -> Result<()> {
    let mut total = 0u64;
    for (i, image) in model.images.iter().enumerate() {
        let at = Location::Image(as_u32(i, Location::File, "image index")?);
        let (w, h) = image.size();
        if w == 0 || h == 0 || image.rgba8().len() != (w as usize).saturating_mul(h as usize).saturating_mul(4) {
            return Err(invalid(at, "invalid image dimensions"));
        }
        limit(at, "image dimension", u64::from(w.max(h)), u64::from(limits.image_dimension))?;
        total = u64::from(w).saturating_mul(u64::from(h)).saturating_mul(4).saturating_add(total);
        limit(at, "decoded image bytes", total, limits.decoded_image_bytes)?;
    }
    Ok(())
}

fn validate_materials(materials: &mut [MaterialAsset], image_count: usize) -> Result<()> {
    for (i, m) in materials.iter_mut().enumerate() {
        let at = Location::Material(as_u32(i, Location::File, "material index")?);
        let check_tex = |slot: Option<TextureRef>| -> Result<()> {
            if let Some(t) = slot
                && (t.image as usize) >= image_count
            {
                return Err(invalid(at, "image index is out of range"));
            }
            Ok(())
        };
        check_tex(m.base_image)?;
        check_tex(m.mr_image)?;
        check_tex(m.normal_image)?;
        m.base_color =
            [factor(m.base_color[0], at)?, factor(m.base_color[1], at)?, factor(m.base_color[2], at)?, factor(m.base_color[3], at)?];
        m.metallic = factor(m.metallic, at)?;
        m.roughness = factor(m.roughness, at)?;
        if !m.normal_scale.is_finite() {
            return Err(invalid(at, "normal scale is not finite"));
        }
        if m.normal_image.is_none() {
            m.normal_scale = 1.0;
        }
        if let Some(cutoff) = m.alpha_cutoff
            && !(cutoff.is_finite() && cutoff >= 0.0)
        {
            return Err(invalid(at, "alphaCutoff is not a non-negative number"));
        }
    }
    Ok(())
}

fn validate_nodes(nodes: &[ModelNode], limits: &ImportLimits) -> Result<()> {
    let mut depths: Vec<u32> = Vec::with_capacity(nodes.len());
    let mut globals: Vec<Mat4> = Vec::with_capacity(nodes.len());
    for (i, node) in nodes.iter().enumerate() {
        let at = Location::Node(as_u32(i, Location::File, "node index")?);
        let (parent_depth, parent_global) = match node.parent {
            None => (0u32, None),
            Some(p) => {
                // Contract: a node's parent comes before it (enforces bounds and acyclicity).
                let pi = p as usize;
                if pi >= i {
                    return Err(invalid(at, "parent index must precede the node"));
                }
                let d = depths.get(pi).copied().ok_or_else(|| invalid(at, "parent index is out of range"))?;
                let g = globals.get(pi).copied();
                (d, g)
            }
        };
        let depth = parent_depth.saturating_add(1);
        limit(at, "node depth", u64::from(depth), u64::from(limits.node_depth))?;
        let local = Mat4::from_cols_array_2d(&node.local);
        if !local.row(3).abs_diff_eq(Vec4::W, 1e-5) {
            return Err(invalid(at, "matrix is not affine"));
        }
        let global = parent_global.map_or(local, |parent| parent * local);
        if !bounded_mat4(&local, MAX_MATRIX_ENTRY) || !bounded_mat4(&global, MAX_MATRIX_ENTRY) {
            return Err(invalid(at, "transform is not finite or too large"));
        }
        depths.push(depth);
        globals.push(global);
    }
    Ok(())
}

fn validate_node_names(node_names: &mut [String], node_count: usize) -> Result<()> {
    if node_names.len() > node_count {
        return Err(invalid(Location::File, "more node names than nodes"));
    }
    for name in node_names {
        *name = name.chars().take(NAME_CHARS).collect();
    }
    Ok(())
}

fn validate_parts(parts: &[ModelPart], node_count: usize, geometry_count: usize, material_count: usize) -> Result<()> {
    for part in parts {
        if (part.node as usize) >= node_count {
            return Err(invalid(Location::Node(part.node), "node index is out of range"));
        }
        if (part.geometry as usize) >= geometry_count {
            return Err(invalid(Location::Primitive { mesh: part.geometry, primitive: 0 }, "geometry index is out of range"));
        }
        if (part.material as usize) >= material_count {
            return Err(invalid(Location::Material(part.material), "material index is out of range"));
        }
    }
    Ok(())
}

fn validate_skins_and_binding(
    rig: &mut Rig,
    parts: &[ModelPart],
    geometries: &[Geometry],
    node_count: usize,
    limits: &ImportLimits,
    warnings: &mut Warnings,
) -> Result<Vec<Option<usize>>> {
    let max_joints = u64::from(limits.joints).min(MAX_JOINTS as u64);
    for (s, skin) in rig.skins.iter().enumerate() {
        let at = Location::Skin(as_u32(s, Location::File, "skin index")?);
        if skin.joints.is_empty() {
            return Err(invalid(at, "a skin without joints"));
        }
        limit(at, "joints per skin", skin.joints.len() as u64, max_joints)?;
        let mut seen = BTreeSet::new();
        for &j in &skin.joints {
            if (j as usize) >= node_count {
                return Err(invalid(at, "a joint is not a node of the scene"));
            }
            if !seen.insert(j) {
                return Err(invalid(at, "a joint is listed twice"));
            }
        }
        if skin.inverse_bind.len() != skin.joints.len() {
            return Err(invalid(at, "fewer or more inverse bind matrices than joints"));
        }
        for cols in &skin.inverse_bind {
            let m = Mat4::from_cols_array_2d(cols);
            if !bounded_mat4(&m, MAX_RIG_VALUE) || !m.row(3).abs_diff_eq(Vec4::W, 1e-4) {
                return Err(invalid(at, "inverse bind matrix is not finite or not affine"));
            }
        }
    }

    let mesh_nodes: BTreeSet<u32> = parts.iter().map(|p| p.node).collect();
    let mut prev_node: Option<u32> = None;
    let mut used_skins = vec![false; rig.skins.len()];
    for &(node, skin) in &rig.skinned_nodes {
        let at = Location::Node(node);
        if (node as usize) >= node_count {
            return Err(invalid(at, "skinned node index is out of range"));
        }
        if prev_node.is_some_and(|p| node <= p) {
            return Err(invalid(at, "skinned_nodes must be sorted and unique by node"));
        }
        prev_node = Some(node);
        if !mesh_nodes.contains(&node) {
            return Err(invalid(at, "a skin without a mesh"));
        }
        let Some(used) = used_skins.get_mut(skin as usize) else {
            return Err(invalid(at, "skin index is out of range"));
        };
        *used = true;
    }

    // Drop unused skins with a warning and remap skinned_nodes indices, matching import/rig.rs.
    let mut remap: Vec<Option<u32>> = vec![None; rig.skins.len()];
    let mut kept_skins: Vec<Skin> = Vec::new();
    for (s, (skin, &used)) in rig.skins.drain(..).zip(used_skins.iter()).enumerate() {
        if used {
            let new_idx = as_u32(kept_skins.len(), Location::File, "skin index")?;
            if let Some(slot) = remap.get_mut(s) {
                *slot = Some(new_idx);
            }
            kept_skins.push(skin);
        } else {
            warnings.ignored(Location::Skin(as_u32(s, Location::File, "skin index")?), "skin");
        }
    }
    rig.skins = kept_skins;
    for &mut (_, ref mut skin) in &mut rig.skinned_nodes {
        if let Some(Some(new_idx)) = remap.get(*skin as usize) {
            *skin = *new_idx;
        }
    }

    // Compute per-geometry minimum joint count and bound total skinned vertices.
    let mut joint_counts: Vec<Option<usize>> = vec![None; geometries.len()];
    let mut drawn = BTreeSet::new();
    let mut skinned_vertices = 0u64;
    for &(node, skin) in &rig.skinned_nodes {
        let count = rig.skins.get(skin as usize).map_or(0, |s| s.joints.len());
        for part in parts.iter().filter(|p| p.node == node) {
            let gi = part.geometry as usize;
            if let Some(slot) = joint_counts.get_mut(gi) {
                *slot = Some(slot.map_or(count, |h| h.min(count)));
            }
            if drawn.insert((gi, skin)) {
                let vcount = geometries.get(gi).map_or(0, |g| g.vertices.len() as u64);
                skinned_vertices = skinned_vertices.saturating_add(vcount);
                limit(Location::File, "skinned vertices", skinned_vertices, u64::from(limits.skinned_vertices))?;
            }
        }
    }
    Ok(joint_counts)
}

fn validate_geometries(
    geometries: &mut [Geometry],
    joint_counts: &[Option<usize>],
    limits: &ImportLimits,
    warnings: &mut Warnings,
) -> Result<Vec<bool>> {
    let mut total_vertices = 0u64;
    let mut total_indices = 0u64;
    let mut has_tangents = Vec::with_capacity(geometries.len());

    for (gi, geom) in geometries.iter_mut().enumerate() {
        let at = Location::Primitive { mesh: as_u32(gi, Location::File, "geometry index")?, primitive: 0 };
        if geom.vertices.is_empty() || geom.indices.is_empty() {
            return Err(invalid(at, "count is 0"));
        }
        total_vertices = total_vertices.saturating_add(geom.vertices.len() as u64);
        total_indices = total_indices.saturating_add(geom.indices.len() as u64);
        limit(at, "vertices", total_vertices, u64::from(limits.vertices))?;
        limit(at, "indices", total_indices, u64::from(limits.indices))?;
        let vertex_count = u32::try_from(geom.vertices.len()).map_err(|_| invalid(at, "too many vertices"))?;
        if !geom.indices.len().is_multiple_of(3) {
            return Err(invalid(at, "the triangle list is not a multiple of 3 long"));
        }
        if geom.indices.iter().any(|&idx| idx >= vertex_count) {
            return Err(invalid(at, "index is out of range"));
        }

        let explicit_tangents = geom.vertices.iter().any(|v| v.tangent != [0.0; 4]);
        for vertex in &mut geom.vertices {
            if !bounded_slice(&vertex.position, MAX_COORDINATE) {
                return Err(invalid(at, "position is not finite or too large"));
            }
            if !bounded_slice(&vertex.uv, MAX_UV) {
                return Err(invalid(at, "texture coordinate is not finite or too large"));
            }
            if !bounded_slice(&vertex.normal, MAX_COORDINATE) {
                return Err(invalid(at, "normal is not finite"));
            }
            let (normal, ok) = unit(Vec3::from_array(vertex.normal), Vec3::Z);
            if !ok {
                warnings.ignored(at, "zero-length normal");
            }
            vertex.normal = normal.to_array();
            if explicit_tangents {
                if !bounded_slice(&vertex.tangent, MAX_COORDINATE) {
                    return Err(invalid(at, "tangent is not finite"));
                }
                let t = Vec4::from_array(vertex.tangent);
                let (xyz, _) = unit(t.truncate(), normal.any_orthonormal_vector());
                vertex.tangent = xyz.extend(if t.w < 0.0 { -1.0 } else { 1.0 }).to_array();
            }
        }
        geom.bounds = Sphere::of(&geom.vertices);
        has_tangents.push(explicit_tangents);

        match joint_counts.get(gi).copied().flatten() {
            Some(joint_count) => {
                if geom.skin.is_empty() || geom.skin.len() != geom.vertices.len() {
                    return Err(invalid(at, "a skinned mesh without matching joints and weights"));
                }
                for s in &mut geom.skin {
                    if !s.weights.iter().all(|w| w.is_finite() && *w >= 0.0 && *w <= MAX_WEIGHT) {
                        return Err(invalid(at, "weight is negative or not finite"));
                    }
                    let mut sum: f32 = s.weights.iter().sum();
                    if sum <= 1e-6 {
                        warnings.ignored(at, "a vertex without weights (bound to its first joint)");
                        (s.weights, sum) = ([1.0, 0.0, 0.0, 0.0], 1.0);
                    }
                    for k in 0..4 {
                        if let (Some(j), Some(w)) = (s.joints.get_mut(k), s.weights.get_mut(k)) {
                            if *w > 0.0 && usize::from(*j) >= joint_count {
                                return Err(invalid(at, "joint index is not a joint of the skin"));
                            }
                            if *w <= 0.0 {
                                *j = 0;
                            }
                            *w /= sum;
                        }
                    }
                }
            }
            None => {
                if !geom.skin.is_empty() {
                    warnings.ignored(at, "skin attributes");
                    geom.skin.clear();
                }
            }
        }
    }
    Ok(has_tangents)
}

fn validate_targets_and_clips(rig: &mut Rig, node_count: usize, limits: &ImportLimits, warnings: &mut Warnings) -> Result<()> {
    for target in &mut rig.targets {
        let &mut Target { node, ref mut rest } = target;
        let at = Location::Node(node);
        if (node as usize) >= node_count {
            return Err(invalid(at, "animation target node is out of range"));
        }
        let &mut Trs { ref translation, ref mut rotation, ref scale } = rest;
        if !bounded_slice(translation, MAX_RIG_VALUE) || !bounded_slice(scale, MAX_RIG_VALUE) {
            return Err(invalid(at, "value is not finite or too large"));
        }
        *rotation = unit_quat(*rotation, at)?;
    }

    let (mut channel_count, mut keyframes) = (0u64, 0u64);
    let mut kept_clips = Vec::with_capacity(rig.clips.len());
    for (ci, mut clip) in rig.clips.drain(..).enumerate() {
        let at = Location::Animation(as_u32(ci, Location::File, "clip index")?);
        channel_count = channel_count.saturating_add(clip.channels.len() as u64);
        limit(at, "animation channels", channel_count, u64::from(limits.channels))?;
        if clip.channels.is_empty() {
            warnings.ignored(at, "animation");
            continue;
        }
        let mut moved = BTreeSet::new();
        let mut duration = 0.0f32;
        for channel in &mut clip.channels {
            if (channel.target as usize) >= rig.targets.len() {
                return Err(invalid(at, "animation channel target is out of range"));
            }
            let path_kind = match &channel.values {
                ChannelValues::Translation(_) => 0u8,
                ChannelValues::Rotation(_) => 1u8,
                ChannelValues::Scale(_) => 2u8,
            };
            if !moved.insert((channel.target, path_kind)) {
                return Err(invalid(at, "two channels move the same thing"));
            }
            if channel.times.is_empty() {
                return Err(invalid(at, "count is 0"));
            }
            keyframes = keyframes.saturating_add(channel.times.len() as u64);
            limit(at, "keyframes", keyframes, u64::from(limits.keyframes))?;
            let increasing = channel.times.windows(2).all(|w| matches!(w, [a, b] if a < b));
            if !(increasing
                && channel.times.first().is_some_and(|&t| t >= 0.0 && t.is_finite())
                && channel.times.last().is_some_and(|&t| t <= MAX_TIME && t.is_finite()))
            {
                return Err(invalid(at, "key times are not increasing from 0 or above"));
            }
            if let Some(&last) = channel.times.last() {
                duration = duration.max(last);
            }
            let per_key = if channel.interpolation == Interpolation::CubicSpline { 3 } else { 1 };
            let expected = channel.times.len().checked_mul(per_key).ok_or_else(|| invalid(at, "key times and values differ in number"))?;
            match &mut channel.values {
                ChannelValues::Translation(vals) | ChannelValues::Scale(vals) => {
                    if vals.len() != expected {
                        return Err(invalid(at, "key times and values differ in number"));
                    }
                    if !vals.iter().all(|v| bounded_slice(v, MAX_RIG_VALUE)) {
                        return Err(invalid(at, "value is not finite or too large"));
                    }
                }
                ChannelValues::Rotation(vals) => {
                    if vals.len() != expected {
                        return Err(invalid(at, "key times and values differ in number"));
                    }
                    let cubic = channel.interpolation == Interpolation::CubicSpline;
                    for (k, v) in vals.iter_mut().enumerate() {
                        if !bounded_slice(v, MAX_RIG_VALUE) {
                            return Err(invalid(at, "value is not finite or too large"));
                        }
                        if !cubic || k % 3 == 1 {
                            *v = unit_quat(*v, at)?;
                        }
                    }
                }
            }
        }
        clip.name = clip.name.chars().take(NAME_CHARS).collect();
        clip.duration = duration;
        kept_clips.push(clip);
    }
    rig.clips = kept_clips;
    Ok(())
}

fn resolve_tangents_and_materials(model: &mut ModelAsset, has_tangents: &mut [bool], warnings: &mut Warnings) -> Result<()> {
    let mut needs_tangents = vec![false; model.geometries.len()];
    for part in &model.parts {
        let uses_normal = model.materials.get(part.material as usize).is_some_and(|m| m.normal_image.is_some());
        if uses_normal && let Some(flag) = needs_tangents.get_mut(part.geometry as usize) {
            *flag = true;
        }
    }
    for (gi, (geom, &needed)) in model.geometries.iter_mut().zip(&needs_tangents).enumerate() {
        if needed && has_tangents.get(gi) == Some(&false) {
            let at = Location::Primitive { mesh: as_u32(gi, Location::File, "geometry index")?, primitive: 0 };
            let generated = tangents::try_generate_tangents(&mut geom.vertices, &geom.indices, at)?;
            if let Some(flag) = has_tangents.get_mut(gi) {
                *flag = generated;
            }
        }
    }

    let part_has_tangents: Vec<bool> =
        model.parts.iter().map(|p| has_tangents.get(p.geometry as usize).copied().unwrap_or(false)).collect();
    let part_locations: Vec<Location> = model.parts.iter().map(|p| Location::Primitive { mesh: p.geometry, primitive: 0 }).collect();
    let mut part_materials: Vec<usize> = model.parts.iter().map(|p| p.material as usize).collect();
    strip_normal_maps(&mut model.materials, &mut part_materials, &part_has_tangents, &part_locations, warnings);
    for (part, &mat) in model.parts.iter_mut().zip(&part_materials) {
        part.material = as_u32(mat, Location::File, "material index")?;
    }
    Ok(())
}
