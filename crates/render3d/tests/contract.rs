//! The frozen layouts, and that the shared fixtures are what they claim to be.

use std::mem::offset_of;

use efeengine_core::glam::Vec3;
use efeengine_core::render::Image;
use efeengine_render3d::ImportLimits;
use efeengine_render3d::contract::*;
use efeengine_render3d::fixtures;

#[test]
fn vertex_and_instance_layouts() {
    assert_eq!((size_of::<Vertex>(), align_of::<Vertex>()), (48, 4));
    assert_eq!(
        [offset_of!(Vertex, position), offset_of!(Vertex, normal), offset_of!(Vertex, uv), offset_of!(Vertex, tangent)],
        [0, 12, 24, 32]
    );
    assert_eq!((size_of::<InstanceGpu>(), align_of::<InstanceGpu>()), (112, 16));
    assert_eq!([offset_of!(InstanceGpu, model), offset_of!(InstanceGpu, normal)], [0, 64]);
}

#[test]
fn uniform_layouts() {
    assert_eq!((size_of::<LightGpu>(), align_of::<LightGpu>()), (48, 16));
    assert_eq!(
        [offset_of!(LightGpu, position_kind), offset_of!(LightGpu, direction_range), offset_of!(LightGpu, color_intensity)],
        [0, 16, 32]
    );
    assert_eq!((size_of::<ViewGpu>(), align_of::<ViewGpu>()), (960, 16));
    assert_eq!(
        [
            offset_of!(ViewGpu, view_projection),
            offset_of!(ViewGpu, view),
            offset_of!(ViewGpu, eye_exposure),
            offset_of!(ViewGpu, ambient),
            offset_of!(ViewGpu, counts),
            offset_of!(ViewGpu, lights),
            offset_of!(ViewGpu, sky),
        ],
        [0, 64, 128, 144, 160, 176, 944]
    );
    assert_eq!((size_of::<MaterialGpu>(), align_of::<MaterialGpu>()), (48, 16));
    assert_eq!([offset_of!(MaterialGpu, base_color), offset_of!(MaterialGpu, factors), offset_of!(MaterialGpu, flags)], [0, 16, 32]);
}

#[test]
fn untrusted_limits_are_within_the_trusted_ones() {
    let (u, t) = (ImportLimits::untrusted(), ImportLimits::trusted());
    assert_eq!((u.glb_bytes, u.image_dimension), (16 << 20, 2048));
    assert_eq!((t.glb_bytes, t.image_dimension), (256 << 20, 8192));
    assert!(u.vertices < t.vertices && u.indices < t.indices && u.decoded_image_bytes < t.decoded_image_bytes);
}

#[test]
fn published_model_places_nodes_and_answers_keys() {
    let model = fixtures::test_model();
    let published = PublishedModel::new(3, model.clone());
    // node 3 hangs on the sphere node
    assert_eq!(published.node_globals[3][3], [0.75, 0.75, 0.0, 1.0]);
    let mut snapshot = AssetSnapshot::default();
    snapshot.models.insert(7, published.into());
    let key = GeometryKey { model: 7, revision: 3, geometry: 1 };
    assert_eq!(snapshot.geometry(key), Some(&model.geometries[1]));
    assert!(snapshot.geometry(GeometryKey { revision: 2, ..key }).is_none(), "another revision");
    let material = MaterialKey { owner: 7, revision: 3, material: 1, standalone: false };
    assert_eq!(snapshot.material(material), Some(&model.materials[1]));
    assert!(snapshot.material(MaterialKey { standalone: true, ..material }).is_none());
}

/// Front faces wind counter-clockwise, normals and tangents are unit and perpendicular, and the
/// tangent basis agrees with the texture coordinates.
fn check_geometry(g: &Geometry) {
    assert_eq!(g.indices.len() % 3, 0);
    for v in &g.vertices {
        let (n, t) = (Vec3::from_array(v.normal), Vec3::from_slice(&v.tangent));
        assert!((n.length() - 1.0).abs() < 1e-5 && (t.length() - 1.0).abs() < 1e-5 && n.dot(t).abs() < 1e-5);
        assert!(Vec3::from_array(v.position).distance(Vec3::from_array(g.bounds.center)) <= g.bounds.radius + 1e-6);
    }
    for tri in g.indices.chunks(3) {
        let [a, b, c] = [0, 1, 2].map(|i| g.vertices[tri[i] as usize]);
        let p = |v: Vertex| Vec3::from_array(v.position);
        let face = (p(b) - p(a)).cross(p(c) - p(a));
        assert!(face.length() > 1e-6, "no empty triangle");
        assert!(face.dot(p(a) + p(b) + p(c)) > 0.0, "counter-clockwise seen from outside");
        let (du1, dv1, du2, dv2) = (b.uv[0] - a.uv[0], b.uv[1] - a.uv[1], c.uv[0] - a.uv[0], c.uv[1] - a.uv[1]);
        let det = du1 * dv2 - du2 * dv1;
        let along_u = ((p(b) - p(a)) * dv2 - (p(c) - p(a)) * dv1) / det;
        let along_v = ((p(c) - p(a)) * du1 - (p(b) - p(a)) * du2) / det;
        let tangent = Vec3::from_slice(&a.tangent);
        assert!(along_u.dot(tangent) > 0.0);
        assert!(Vec3::from_array(a.normal).cross(tangent).dot(along_v) * a.tangent[3] < 0.0, "bitangent is -v");
    }
}

#[test]
fn procedural_geometry_is_consistent() {
    let cube = fixtures::cube();
    assert_eq!((cube.vertices.len(), cube.indices.len()), (24, 36));
    check_geometry(&cube);
    let sphere = fixtures::sphere(16, 8);
    assert_eq!((sphere.vertices.len(), sphere.indices.len()), (17 * 9, 16 * 7 * 2 * 3));
    check_geometry(&sphere);
}

#[test]
fn test_glb_is_a_valid_gltf_holding_the_test_model() {
    let model = fixtures::test_model();
    let bytes = fixtures::test_glb();
    assert!(bytes.len() < 32 << 10);
    // the crate's own validation; the importer adds its preflight
    let gltf = gltf::Gltf::from_slice(&bytes).expect("valid glTF");
    let bin = gltf.blob.as_deref().expect("BIN chunk");
    let buffer = |_: gltf::Buffer<'_>| Some(bin);
    assert_eq!(gltf.nodes().count(), model.nodes.len());
    assert_eq!(gltf.materials().count(), model.materials.len());
    let meshes: Vec<_> = gltf.meshes().collect();
    assert_eq!(meshes.len(), 2, "the cube mesh is shared by two nodes");
    for (mesh, geometry) in meshes.iter().zip(&model.geometries) {
        let primitive = mesh.primitives().next().expect("primitive");
        let reader = primitive.reader(buffer);
        let positions: Vec<[f32; 3]> = reader.read_positions().expect("positions").collect();
        assert_eq!(positions, geometry.vertices.iter().map(|v| v.position).collect::<Vec<_>>());
        let indices: Vec<u32> = reader.read_indices().expect("indices").into_u32().collect();
        assert_eq!(indices, geometry.indices);
    }
    let image = gltf.images().next().expect("image");
    let gltf::image::Source::View { view, mime_type } = image.source() else { panic!("embedded") };
    assert_eq!(mime_type, "image/png");
    let png = &bin[view.offset()..view.offset() + view.length()];
    assert_eq!(Image::from_png(png).expect("decodes"), fixtures::test_image());
}
