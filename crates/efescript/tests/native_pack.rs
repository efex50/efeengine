//! End-to-end `efescript pack` and `efescript inspect` tests for format 3 native mods.

use std::path::PathBuf;
use std::process::{Command, Output};

use efemod::native::{blake3_hex, AbiExports, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry};
use efemod::{Package, ReadLimits};

const BIN: &str = env!("CARGO_BIN_EXE_efescript");
const LINUX: &str = "x86_64-unknown-linux-gnu";
const WIN: &str = "x86_64-pc-windows-msvc";
const LINUX_PATH: &str = "native/x86_64-unknown-linux-gnu/libfastmath.so";
const WIN_FILE: &str = "fastmath.dll";
const LINUX_BYTES: &[u8] = b"\x7fELF-not-a-real-library-never-loaded";
const WIN_BYTES: &[u8] = b"MZ-not-a-real-library-never-loaded";

fn efescript(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().expect("spawn efescript")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("efescript-native-pack-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Scratch(dir)
    }

    fn write_bytes(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        std::fs::write(&p, bytes).expect("write");
        p
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }

    fn s(&self, rel: &str) -> String {
        self.path(rel).to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn descriptor_json() -> String {
    let mut lay = efe_native_abi::types::LayoutDesc {
        name: "Vec3".into(),
        size: 12,
        align: 4,
        fields: vec![
            efe_native_abi::types::FieldDesc::new("x", 0, efe_native_abi::types::Prim::F32, 1),
            efe_native_abi::types::FieldDesc::new("y", 4, efe_native_abi::types::Prim::F32, 1),
            efe_native_abi::types::FieldDesc::new("z", 8, efe_native_abi::types::Prim::F32, 1),
        ],
        layout_hash: 0,
    };
    lay.layout_hash = efe_native_abi::compute_layout_hash(&lay);
    let mut desc = NativeDescriptor {
        abi: 1,
        id: "fastmath".into(),
        version: "1.0.0".into(),
        flags: 0,
        layouts: vec![lay],
        functions: vec![efe_native_abi::types::FunctionDesc {
            id: 0,
            name: "dot".into(),
            doc: "Return the dot product.".into(),
            params: vec![
                efe_native_abi::types::ParamDesc::new("a", efe_native_abi::types::ApiType::Struct("Vec3".into())),
                efe_native_abi::types::ParamDesc::new("b", efe_native_abi::types::ApiType::Struct("Vec3".into())),
            ],
            results: vec![efe_native_abi::types::ParamDesc::new("result", efe_native_abi::types::ApiType::F32)],
            flags: 0,
            signature_hash: 0,
        }],
        platforms: vec![
            PlatformEntry {
                target: LINUX.into(),
                library: LibraryLocation::Embedded { path: LINUX_PATH.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(LINUX_BYTES),
                size: Some(LINUX_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
            PlatformEntry {
                target: WIN.into(),
                library: LibraryLocation::External { file: WIN_FILE.into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: blake3_hex(WIN_BYTES),
                size: Some(WIN_BYTES.len() as u64),
                abi_exports: AbiExports::default(),
                exports: Vec::new(),
            },
        ],
    };
    desc.finalize().unwrap();
    desc.to_json()
}

#[test]
fn pack_and_inspect_format3_mixed_native_mod() {
    let s = Scratch::new("mixed");
    s.write_bytes(
        "fastmath/mod.toml",
        br#"[mod]
id = "fastmath"
version = "1.0.0"

[permissions]
native = true

[native]
descriptor = "fastmath.efnative.json"
required = false
"#,
    );
    s.write_bytes("fastmath/fastmath.efnative.json", descriptor_json().as_bytes());
    s.write_bytes(&format!("fastmath/{LINUX_PATH}"), LINUX_BYTES);
    // Present beside mod.toml to verify hash; must NOT be embedded in the .efmod.
    s.write_bytes(&format!("fastmath/{WIN_FILE}"), WIN_BYTES);

    let out_efmod = s.s("fastmath-1.0.0.efmod");
    let pack = efescript(&["pack", &s.s("fastmath"), "-o", &out_efmod]);
    assert!(pack.status.success(), "pack failed: {}", String::from_utf8_lossy(&pack.stderr));

    let pkg_bytes = std::fs::read(&out_efmod).unwrap();
    let pkg = Package::read(&pkg_bytes, &ReadLimits::default()).unwrap();
    assert_eq!(pkg.manifest.format_version(), 3);
    assert!(pkg.manifest.permissions.native);
    let np = pkg.native.unwrap();
    assert_eq!(np.embedded.len(), 1);
    assert_eq!(np.embedded_bytes(LINUX_PATH), Some(LINUX_BYTES));
    assert!(pkg.ignored.is_empty());

    let inspect = efescript(&["inspect", &out_efmod]);
    assert!(inspect.status.success(), "inspect failed: {}", String::from_utf8_lossy(&inspect.stderr));
    let text = String::from_utf8_lossy(&inspect.stdout);
    assert!(text.contains("format_version: 3"), "{text}");
    assert!(text.contains("native\n"), "{text}");
    assert!(text.contains("embedded") && text.contains(LINUX) && text.contains(LINUX_PATH), "{text}");
    assert!(text.contains("external") && text.contains(WIN) && text.contains(WIN_FILE), "{text}");
    assert!(text.contains(&blake3_hex(LINUX_BYTES)) && text.contains(&blake3_hex(WIN_BYTES)), "{text}");
    assert!(text.contains(&format!("{} bytes", LINUX_BYTES.len())), "{text}");
    assert!(text.contains(&format!("{} bytes", WIN_BYTES.len())), "{text}");
    assert!(text.contains("dot(a: &Vec3, b: &Vec3) -> f32"), "{text}");
}

#[test]
fn pack_refuses_missing_native_permission_and_bad_hash() {
    let s = Scratch::new("bad");
    s.write_bytes(
        "fastmath/mod.toml",
        br#"[mod]
id = "fastmath"
version = "1.0.0"

[native]
descriptor = "fastmath.efnative.json"
"#,
    );
    s.write_bytes("fastmath/fastmath.efnative.json", descriptor_json().as_bytes());
    s.write_bytes(&format!("fastmath/{LINUX_PATH}"), LINUX_BYTES);
    let out = efescript(&["pack", &s.s("fastmath"), "-o", &s.s("out.efmod")]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("native = true"));

    s.write_bytes(
        "fastmath/mod.toml",
        br#"[mod]
id = "fastmath"
version = "1.0.0"

[permissions]
native = true

[native]
descriptor = "fastmath.efnative.json"
"#,
    );
    s.write_bytes(&format!("fastmath/{LINUX_PATH}"), b"tampered-bytes");
    let out = efescript(&["pack", &s.s("fastmath"), "-o", &s.s("out2.efmod")]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains(&blake3_hex(LINUX_BYTES)) && err.contains(&blake3_hex(b"tampered-bytes")), "{err}");
}

#[test]
fn pack_and_inspect_native_mod_with_buke_glue_and_system() {
    let s = Scratch::new("buke_glue");
    s.write_bytes(
        "fastmath/mod.toml",
        br#"[mod]
id = "fastmath"
version = "1.0.0"

[permissions]
native = true

[build]
entry = "src/glue.buke"

[native]
descriptor = "fastmath.efnative.json"
required = true
"#,
    );
    s.write_bytes("fastmath/fastmath.efnative.json", descriptor_json().as_bytes());
    s.write_bytes(&format!("fastmath/{LINUX_PATH}"), LINUX_BYTES);
    s.write_bytes("fastmath/src/glue.buke", b"@server_system\nfunc tick(dt: float):\n    pass\n");

    let out_efmod = s.s("fastmath-1.0.0.efmod");
    let pack = efescript(&["pack", &s.s("fastmath"), "-o", &out_efmod]);
    assert!(pack.status.success(), "pack failed: {}", String::from_utf8_lossy(&pack.stderr));

    let pkg_bytes = std::fs::read(&out_efmod).unwrap();
    let pkg = Package::read(&pkg_bytes, &ReadLimits::default()).unwrap();
    assert_eq!(pkg.manifest.format_version(), 3);
    assert_eq!(pkg.manifest.systems.len(), 1);
    assert!(pkg.roots.is_some());
    assert!(pkg.native.is_some());

    let inspect = efescript(&["inspect", &out_efmod]);
    assert!(inspect.status.success(), "inspect failed: {}", String::from_utf8_lossy(&inspect.stderr));
    let text = String::from_utf8_lossy(&inspect.stdout);
    assert!(text.contains("systems:\n  tick frame Server"), "{text}");
    assert!(text.contains("required: true"), "{text}");
    assert!(text.contains("has_fallback: false"), "{text}");
    assert!(text.contains("embedded") && text.contains("external"), "{text}");
}
