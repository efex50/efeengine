//! What the importer accepts and what it makes of it.

mod common;

use common::{Glb, floats, triangle};
use efeengine_render3d::contract::*;
use efeengine_render3d::{ImportLimits, fixtures, import_glb};
use serde_json::json;

fn import(glb: &Glb) -> ImportedModel {
    import_glb(&glb.bytes(), &ImportLimits::untrusted()).unwrap()
}

fn warned(model: &ImportedModel, kind: &ImportWarningKind) -> bool {
    model.warnings.iter().any(|w| &w.kind == kind)
}

#[test]
fn the_fixture_imports_as_the_fixture_model() {
    for limits in [ImportLimits::untrusted(), ImportLimits::trusted()] {
        let imported = import_glb(&fixtures::test_glb(), &limits).unwrap();
        assert_eq!(imported.model, fixtures::test_model());
        assert_eq!(imported.warnings, []);
    }
}

#[test]
fn blend_alpha_mode_imports_and_round_trips() {
    let mut glb = triangle();
    glb.json["materials"] = json!([{
        "pbrMetallicRoughness": { "baseColorFactor": [1.0, 0.5, 0.25, 0.4] },
        "alphaMode": "BLEND"
    }]);
    glb.json["meshes"][0]["primitives"][0]["material"] = json!(0);
    let imported = import(&glb);
    assert_eq!(imported.model.materials[0].blend, BlendMode::Alpha);
    assert_eq!(imported.model.materials[0].alpha_cutoff, None);
    assert!((imported.model.materials[0].base_color[3] - 0.4).abs() < 1e-6);

    let reencoded = fixtures::write_glb(&imported.model);
    let again = import_glb(&reencoded, &ImportLimits::untrusted()).unwrap();
    assert_eq!(again.model.materials[0].blend, BlendMode::Alpha);
    assert_eq!(again.model.materials[0].alpha_cutoff, None);
}

#[test]
fn a_bare_triangle_gets_normals_indices_and_the_default_material() {
    let imported = import(&triangle());
    let geometry = &imported.model.geometries[0];
    assert_eq!(geometry.indices, [0, 1, 2]);
    assert!(geometry.vertices.iter().all(|v| v.normal == [0.0, 0.0, 1.0] && v.uv == [0.0; 2] && v.tangent == [0.0; 4]));
    assert_eq!(imported.model.materials, [MaterialAsset::default()]);
    assert_eq!(imported.model.parts, [ModelPart { node: 0, geometry: 0, material: 0 }]);
    assert!(warned(&imported, &ImportWarningKind::GeneratedNormals));
}

#[test]
fn generated_normals_are_weighted_by_area() {
    let mut glb = triangle();
    // two triangles sharing the edge 0-1: one in the xy plane (area 0.5), one in xz (area 2)
    let view = glb.view(&floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 4.0]), None);
    let position = glb.accessor(view, 0, 5126, 4, "VEC3");
    glb.set(&format!("/accessors/{position}"), "min", json!([0, 0, 0])).set(&format!("/accessors/{position}"), "max", json!([1, 1, 4]));
    let view = glb.view(&[0, 1, 2, 0, 3, 1], None);
    let indices = glb.accessor(view, 0, 5121, 6, "SCALAR");
    *glb.at("/meshes/0/primitives/0") = json!({ "attributes": { "POSITION": position }, "indices": indices });
    let model = import(&glb).model;
    let n = model.geometries[0].vertices[0].normal;
    let expected = [0.0f32, 4.0, 1.0];
    let length = 17f32.sqrt();
    assert!(n.iter().zip(expected).all(|(a, b)| (a - b / length).abs() < 1e-6), "{n:?}");
}

#[test]
fn interleaved_attributes_normalized_uvs_and_wide_and_narrow_indices() {
    // position (12 bytes), uv as normalized u16 (4 bytes), stride 16
    let mut data = Vec::new();
    for (p, uv) in [([0.0f32, 0.0, 0.0], [0u16, 0]), ([1.0, 0.0, 0.0], [65535, 0]), ([0.0, 1.0, 0.0], [0, 32768])] {
        data.extend(floats(&p));
        data.extend(uv.iter().flat_map(|v| v.to_le_bytes()));
    }
    for (component, indices) in [(5121, vec![2u8, 0, 1]), (5123, vec![2, 0, 0, 0, 1, 0]), (5125, vec![2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0])]
    {
        let mut glb = triangle();
        let view = glb.view(&data, Some(16));
        let position = glb.accessor(view, 0, 5126, 3, "VEC3");
        glb.set(&format!("/accessors/{position}"), "min", json!([0, 0, 0])).set(&format!("/accessors/{position}"), "max", json!([1, 1, 0]));
        let uv = glb.accessor(view, 12, 5123, 3, "VEC2");
        glb.set(&format!("/accessors/{uv}"), "normalized", json!(true));
        let view = glb.view(&indices, None);
        let indices = glb.accessor(view, 0, component, 3, "SCALAR");
        *glb.at("/meshes/0/primitives/0") = json!({ "attributes": { "POSITION": position, "TEXCOORD_0": uv }, "indices": indices });
        let geometry = &import(&glb).model.geometries[0];
        assert_eq!(geometry.indices, [2, 0, 1]);
        assert_eq!(geometry.vertices[1].position, [1.0, 0.0, 0.0]);
        assert_eq!(geometry.vertices[1].uv, [1.0, 0.0]);
        assert_eq!(geometry.vertices[2].uv, [0.0, 32768.0 / 65535.0]);
    }
}

#[test]
fn normalized_byte_uvs() {
    let mut glb = triangle();
    let view = glb.view(&[0, 0, 0, 0, 255, 0, 0, 0, 0, 51, 0, 0], Some(4));
    let uv = glb.accessor(view, 0, 5121, 3, "VEC2");
    glb.set(&format!("/accessors/{uv}"), "normalized", json!(true));
    glb.set("/meshes/0/primitives/0/attributes", "TEXCOORD_0", json!(uv));
    let model = import(&glb).model;
    let uvs: Vec<_> = model.geometries[0].vertices.iter().map(|v| v.uv).collect();
    assert_eq!(uvs[..2], [[0.0, 0.0], [1.0, 0.0]]);
    assert!(uvs[2][0] == 0.0 && (uvs[2][1] - 0.2).abs() < 1e-6, "{uvs:?}");
}

#[test]
fn parents_come_first_and_a_shared_mesh_has_one_geometry() {
    let mut glb = triangle();
    // the file lists the child, then an unrelated root, then the parent
    glb.json["nodes"] = json!([
        { "mesh": 0, "translation": [0, 1, 0] },
        { "mesh": 0 },
        { "children": [0], "scale": [2, 2, 2] },
        { "mesh": 0 },
    ]);
    glb.json["scenes"] = json!([{ "nodes": [2, 1] }]);
    let model = import(&glb).model;
    // node 3 is not in the scene; the parent moves in front of its child
    assert_eq!(model.nodes.iter().map(|n| n.parent).collect::<Vec<_>>(), [None, Some(0), None]);
    assert_eq!(model.geometries.len(), 1);
    assert_eq!(model.parts.iter().map(|p| (p.node, p.geometry)).collect::<Vec<_>>(), [(1, 0), (2, 0)]);
    let globals = PublishedModel::new(1, model).node_globals;
    assert_eq!(globals[1][3], [0.0, 2.0, 0.0, 1.0]);
}

#[test]
fn the_default_scene_is_chosen_else_the_first() {
    let mut glb = triangle();
    glb.json["nodes"] = json!([{ "mesh": 0 }, { "mesh": 0, "translation": [5, 0, 0] }]);
    glb.json["scenes"] = json!([{ "nodes": [0] }, { "nodes": [1] }]);
    assert_eq!(import(&glb).model.nodes[0].local[3][0], 0.0);
    glb.json["scene"] = json!(1);
    assert_eq!(import(&glb).model.nodes[0].local[3][0], 5.0);
}

#[test]
fn samplers_and_material_flags() {
    let mut glb = Glb::test();
    glb.json["samplers"][0] = json!({ "wrapS": 33071, "wrapT": 33648, "magFilter": 9728, "minFilter": 9987 });
    glb.set("/materials/0", "alphaMode", json!("MASK")).set("/materials/0", "doubleSided", json!(true));
    glb.set("/materials/1", "extensions", json!({ "KHR_materials_unlit": {} }));
    glb.json["extensionsUsed"] = json!(["KHR_materials_unlit"]);
    glb.json["extensionsRequired"] = json!(["KHR_materials_unlit"]);
    let imported = import(&glb);
    let [textured, plain] = &imported.model.materials[..] else { panic!() };
    assert_eq!((textured.alpha_cutoff, textured.double_sided, textured.unlit), (Some(0.5), true, false));
    assert_eq!((plain.alpha_cutoff, plain.unlit), (None, true));
    let sampler = textured.base_image.unwrap().sampler;
    assert_eq!(sampler, Sampler { wrap_u: Wrap::Clamp, wrap_v: Wrap::Mirror, mag: TexFilter::Nearest, min: TexFilter::Linear });
    assert!(warned(&imported, &ImportWarningKind::MipmapsIgnored));

    glb.json["samplers"][0] = json!({});
    glb.set("/materials/0", "alphaCutoff", json!(0.25));
    let imported = import(&glb);
    assert_eq!(imported.model.materials[0].alpha_cutoff, Some(0.25));
    assert_eq!(imported.model.materials[0].base_image.unwrap().sampler, Sampler::default());
}

#[test]
fn a_normal_map_is_removed_from_geometry_without_uvs_or_tangents() {
    // the cube and the sphere share material 0, and the sphere has neither UVs nor tangents
    let mut glb = Glb::test();
    glb.set("/materials/0", "normalTexture", json!({ "index": 0, "scale": 0.5 }));
    glb.set("/meshes/1/primitives/0", "material", json!(0));
    glb.remove("/meshes/1/primitives/0/attributes", "TANGENT");
    glb.remove("/meshes/1/primitives/0/attributes", "TEXCOORD_0");
    let imported = import(&glb);
    let model = &imported.model;
    assert!(warned(&imported, &ImportWarningKind::MissingTangents));
    assert_eq!(model.materials.len(), 3, "a copy without the map");
    let material_of = |geometry| model.parts.iter().find(|p| p.geometry == geometry).unwrap().material as usize;
    let (with, without) = (&model.materials[material_of(0)], &model.materials[material_of(1)]);
    assert!(with.normal_image.is_some() && with.normal_scale == 0.5);
    assert!(without.normal_image.is_none() && without.normal_scale == 1.0);
    assert_eq!(without.base_image, with.base_image);

    // no user has tangents or UVs: the material itself loses the map, and nothing is copied
    glb.remove("/meshes/0/primitives/0/attributes", "TANGENT");
    glb.remove("/meshes/0/primitives/0/attributes", "TEXCOORD_0");
    let model = import(&glb).model;
    assert_eq!(model.materials.len(), 2);
    assert!(model.materials.iter().all(|m| m.normal_image.is_none()));
}

#[test]
fn imported_normal_mapped_mesh_generates_tangents_and_keeps_explicit_ones() {
    use efeengine_core::glam::Vec3;

    let mut glb = Glb::test();
    glb.set("/materials/0", "normalTexture", json!({ "index": 0, "scale": 0.5 }));
    glb.set("/meshes/1/primitives/0", "material", json!(0));
    glb.remove("/meshes/1/primitives/0/attributes", "TANGENT");

    // Put a distinctive explicit tangent on vertex 0 of the cube to verify it is never replaced.
    let explicit = [0.0f32, 1.0, 0.0, -1.0];
    let cube_accessor = glb.json["meshes"][0]["primitives"][0]["attributes"]["TANGENT"].as_u64().unwrap() as usize;
    let view_idx = glb.json["accessors"][cube_accessor]["bufferView"].as_u64().unwrap() as usize;
    let offset = glb.json["bufferViews"][view_idx]["byteOffset"].as_u64().unwrap() as usize;
    for (i, f) in explicit.iter().enumerate() {
        glb.bin[offset + i * 4..offset + (i + 1) * 4].copy_from_slice(&f.to_le_bytes());
    }

    let imported = import(&glb);
    let model = &imported.model;
    assert!(!warned(&imported, &ImportWarningKind::MissingTangents), "warnings: {:?}", imported.warnings);
    assert_eq!(model.materials.len(), 2, "normal map stays on shared material");
    assert!(model.materials[0].normal_image.is_some());
    assert_eq!(model.materials[0].normal_scale, 0.5);
    assert_eq!(model.geometries[0].vertices[0].tangent, explicit, "explicit tangent must not be replaced");

    // The sphere got valid unit orthogonal tangents with finite handedness.
    for v in &model.geometries[1].vertices {
        let t = Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
        let n = Vec3::from_array(v.normal);
        assert!(t.is_finite() && (t.length() - 1.0).abs() < 1e-4, "{v:?}");
        assert!(t.dot(n).abs() < 1e-4, "{v:?}");
        assert!(v.tangent[3] == 1.0 || v.tangent[3] == -1.0, "{v:?}");
    }
    // Check an equatorial vertex matches fixtures::sphere() (+U tangent, w = +1).
    let expected_sphere = fixtures::sphere(16, 8);
    let eq = (4 * 17 + 2) as usize;
    let got_t = Vec3::from_slice(&model.geometries[1].vertices[eq].tangent);
    let exp_t = Vec3::from_slice(&expected_sphere.vertices[eq].tangent);
    assert!(got_t.abs_diff_eq(exp_t, 1e-2), "got {got_t:?}, expected {exp_t:?}");
    assert_eq!(model.geometries[1].vertices[eq].tangent[3], 1.0);
}

#[test]
fn harmless_extras_are_warnings() {
    let mut glb = Glb::test();
    let position = glb.json["meshes"][0]["primitives"][0]["attributes"]["POSITION"].clone();
    let uv = glb.json["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"].clone();
    glb.set("/meshes/0/primitives/0/attributes", "TEXCOORD_1", uv);
    glb.set("/meshes/0/primitives/0/attributes", "COLOR_0", position.clone());
    glb.set("/meshes/0/primitives/0/attributes", "_CUSTOM", position);
    glb.set("/materials/0", "emissiveFactor", json!([1, 0, 0]));
    glb.set("/materials/0", "occlusionTexture", json!({ "index": 0 }));
    glb.set("/materials/0", "extras", json!([1, 2, 3]));
    glb.set("/asset", "extras", json!(7));
    glb.set("/nodes/0", "camera", json!(0));
    glb.push("cameras", json!({ "type": "perspective", "perspective": { "yfov": 1, "znear": 0.1 } }));
    glb.push("animations", json!({ "channels": [], "samplers": [] }));
    glb.json["extensionsUsed"] = json!(["KHR_materials_specular"]);
    let imported = import(&glb);
    assert_eq!(imported.model, fixtures::test_model());
    let ignored: Vec<_> =
        imported.warnings.iter().filter_map(|w| if let ImportWarningKind::Ignored(s) = w.kind { Some(s) } else { None }).collect();
    for what in ["additional UV set", "vertex colours", "vertex attribute", "emissive", "occlusion", "camera", "animation", "extension"] {
        assert!(ignored.contains(&what), "{what} in {ignored:?}");
    }
}

#[test]
fn unused_images_are_not_decoded() {
    let mut glb = Glb::test();
    // a JPEG that only the emissive slot uses, in front of the used PNG
    let view = glb.view(&[0xff, 0xd8, 0xff, 0xd9], None);
    let images = glb.at("/images").as_array_mut().unwrap();
    images.insert(0, json!({ "bufferView": view, "mimeType": "image/jpeg" }));
    glb.set("/textures/0", "source", json!(1));
    glb.push("textures", json!({ "source": 0 }));
    glb.set("/materials/0", "emissiveTexture", json!({ "index": 1 }));
    let imported = import(&glb);
    assert_eq!(imported.model, fixtures::test_model());
    assert!(warned(&imported, &ImportWarningKind::Ignored("JPEG image")));
}

#[test]
fn a_texture_on_the_second_uv_set_is_left_out() {
    let mut glb = Glb::test();
    glb.set("/materials/0/pbrMetallicRoughness/baseColorTexture", "texCoord", json!(1));
    let imported = import(&glb);
    assert_eq!(imported.model.materials[0].base_image, None);
    assert!(imported.model.images.is_empty());
    assert!(warned(&imported, &ImportWarningKind::Ignored("texture on a second UV set")));
}
