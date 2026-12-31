//! Dedicated integration test process for process-wide mapped image limits and restart signaling.

#[path = "support/mod.rs"]
mod support;

use std::path::Path;

use efe_native_abi::types::{ApiType as NApi, ParamDesc};
use efe_native_abi::{LibraryLocation, MODULE_FLAG_STATEFUL};
use efe_native_host::{NativeHost, NativeHostConfig};
use efeengine_core::efemod::native::{NativePlatform, blake3_hex};
use efeengine_core::mods::{ApprovedLibrarySource, ExternalProviderFactory, ProviderError};

#[test]
fn enforces_mapped_image_count_and_byte_limits_without_double_mapping() {
    let Some(cc) = support::find_cc() else {
        return;
    };
    let target = support::host_target_str();
    let dir = support::unique_temp_dir("limits");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample_c.c");
    let so_a = dir.join("liba.so");
    let so_b = dir.join("libb.so");
    support::compile_c_lib(cc, &src, &so_a, &[("MOD_ID", "\"moda\"".into()), ("ADD_BIAS", "1".into())]);
    support::compile_c_lib(cc, &src, &so_b, &[("MOD_ID", "\"modb\"".into()), ("ADD_BIAS", "2".into())]);
    let bytes_a = std::fs::read(&so_a).expect("read a");
    let bytes_b = std::fs::read(&so_b).expect("read b");

    let make = |id: &str, bytes: &[u8]| {
        let layouts = vec![support::make_vec3_layout()];
        let fns = vec![
            support::make_fn(
                0,
                "add_i32",
                "Add.",
                vec![ParamDesc::new("a", NApi::I32), ParamDesc::new("b", NApi::I32)],
                vec![ParamDesc::new("out", NApi::I32)],
                &layouts,
            ),
            support::make_fn(
                1,
                "scale_vec",
                "Scale.",
                vec![ParamDesc::new("v", NApi::Struct("Point3".into())), ParamDesc::new("factor", NApi::F32)],
                vec![ParamDesc::new("sum", NApi::F32)],
                &layouts,
            ),
            support::make_fn(
                2,
                "xor_bytes",
                "XOR.",
                vec![ParamDesc::new("data", NApi::Bytes), ParamDesc::new("key", NApi::I32)],
                vec![ParamDesc::new("len", NApi::I32)],
                &layouts,
            ),
            support::make_fn(3, "str_len", "Len.", vec![ParamDesc::new("s", NApi::Str)], vec![ParamDesc::new("len", NApi::I32)], &layouts),
        ];
        let path = format!("native/{target}/lib{id}.so");
        let desc = support::make_descriptor(
            id,
            "1.0.0",
            MODULE_FLAG_STATEFUL,
            layouts,
            fns,
            LibraryLocation::Embedded { path: path.clone() },
            bytes,
            target,
        );
        let plat = NativePlatform {
            target: target.into(),
            library: LibraryLocation::Embedded { path },
            hash_algorithm: efe_native_abi::HashAlgorithm::Blake3,
            hash: blake3_hex(bytes),
            size: bytes.len() as u64,
        };
        (desc, plat)
    };

    let (desc_a, plat_a) = make("moda", &bytes_a);
    let (desc_b, plat_b) = make("modb", &bytes_b);
    let req_a =
        support::make_request(&desc_a, &plat_a, target, *blake3::hash(&bytes_a).as_bytes(), ApprovedLibrarySource::Embedded(&bytes_a));
    let req_b =
        support::make_request(&desc_b, &plat_b, target, *blake3::hash(&bytes_b).as_bytes(), ApprovedLibrarySource::Embedded(&bytes_b));

    let host =
        NativeHost::new(NativeHostConfig { max_mapped_images: 1, max_mapped_bytes: 64 * 1024 * 1024, ..NativeHostConfig::default() });
    assert_eq!(host.stats().count, 0);

    // Map image A.
    let p_a = host.prepare(&req_a).expect("load moda");
    assert_eq!(host.stats().count, 1);
    assert_eq!(host.stats().total_bytes, bytes_a.len() as u64);
    assert!(!host.stats().restart_required);
    drop(p_a);

    // Re-loading image A reuses the pinned image and does NOT trigger the 1-image limit.
    let p_a2 = host.prepare(&req_a).expect("reload moda");
    assert_eq!(host.stats().count, 1);
    assert!(!host.stats().restart_required);
    drop(p_a2);

    // Mapping distinct image B exceeds max_mapped_images = 1 -> restart required!
    let err = host.prepare(&req_b).err().expect("count limit must refuse modb");
    assert!(matches!(err, ProviderError::BudgetExceeded(ref m) if m.contains("restart")), "{err:?}");
    assert!(host.stats().restart_required);
    assert_eq!(host.stats().count, 1);

    // Byte limit also refuses modb even when count limit allows it.
    let byte_host = NativeHost::new(NativeHostConfig {
        max_mapped_images: 10,
        max_mapped_bytes: (bytes_a.len() as u64) + 1,
        ..NativeHostConfig::default()
    });
    let err = byte_host.prepare(&req_b).err().expect("byte limit must refuse modb");
    assert!(matches!(err, ProviderError::BudgetExceeded(ref m) if m.contains("restart")), "{err:?}");
    assert!(byte_host.stats().restart_required);

    let _ = std::fs::remove_dir_all(&dir);
}
