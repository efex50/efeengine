#![no_main]
//! Feeds arbitrary bytes to the `.efnav` decoder, validator and incremental `AssetLoadJob`
//! under tight resource limits. Any file that decodes cleanly must pass `validate_mesh` and
//! round-trip identically through `encode_navmesh`.

use efeengine_navigation::{
    AssetLimits, AssetLoadJob, BakeKernel, DEFAULT_ASSET_CHUNK_BYTES, decode_navmesh, encode_navmesh, validate_mesh,
};
use efeengine_platform::Bytes;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = AssetLimits {
        max_file_bytes: 64 * 1024,
        max_sections: 16,
        max_tiles: 64,
        max_vertices: 2048,
        max_regions: 512,
        max_transitions: 2048,
        max_actions: 256,
        max_vertices_per_polygon: 8,
        max_outgoing_per_region: 64,
        max_memory_bytes: 2 * 1024 * 1024,
    };
    if let Ok(map) = decode_navmesh(data, &limits) {
        validate_mesh(&map.mesh).expect("decoded mesh must satisfy validate_mesh");
        let reencoded = encode_navmesh(&map, &limits).expect("decoded mesh must re-encode");
        let map2 = decode_navmesh(&reencoded, &limits).expect("re-encoded mesh must decode");
        assert_eq!(map.mode, map2.mode);
        assert_eq!(map.input_hash, map2.input_hash);
        assert_eq!(map.algorithm_revision, map2.algorithm_revision);
        assert_eq!(map.mesh.regions(), map2.mesh.regions());
        assert_eq!(map.mesh.vertices(), map2.mesh.vertices());
        assert_eq!(map.mesh.transitions(), map2.mesh.transitions());
        assert_eq!(map.mesh.portals(), map2.mesh.portals());
        assert_eq!(map.mesh.actions(), map2.mesh.actions());
    }

    // Exercise the incremental streaming/chunked path with small bounded chunks.
    let bytes: Bytes = data.into();
    let chunk = DEFAULT_ASSET_CHUNK_BYTES.min(64);
    let mut job = AssetLoadJob::from_bytes(bytes, None, 0, limits, chunk);
    for _ in 0..4096 {
        match job.step(16, None) {
            Ok(Some(map)) => {
                validate_mesh(&map.mesh).expect("stream-decoded mesh must satisfy validate_mesh");
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
});
