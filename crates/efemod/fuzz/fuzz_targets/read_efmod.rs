#![no_main]
//! `.efmod` bytes. The first byte picks how the rest is read:
//!
//! - 0: a package as it is, then again with its 7z header CRCs recomputed;
//! - 1: `manifest.json` and `module.efvm` separated by 0xFF, put through the checks
//!   `Package::read` makes after unpacking (no archive, so mutants are cheap and reach them);
//! - 2: manifests separated by 0xFF, resolved against each other.

use efemod::{Candidate, Manifest, Package, ReadLimits, check_module, container, resolve};
use libfuzzer_sys::fuzz_target;

const LIMITS: ReadLimits = ReadLimits {
    file_size: 1 << 20,
    entries: 64,
    header_size: 1 << 16,
    dictionary_size: 1 << 20,
    name_bytes: 240,
    name_segments: 16,
    manifest_size: 1 << 16,
    module_size: 1 << 20,
    asset_size: 1 << 20,
    total_size: 1 << 22,
};

fuzz_target!(|data: &[u8]| {
    let Some((&mode, data)) = data.split_first() else { return };
    match mode % 3 {
        0 => {
            read(data);
            read(&sealed(data));
        }
        1 => manifest_and_module(data),
        _ => resolve_all(data),
    }
});

fn read(bytes: &[u8]) {
    let _ = container::read(bytes, &LIMITS);
    if let Ok(package) = Package::read(bytes, &LIMITS) {
        let _ = package.index().to_json();
    }
}

fn manifest_and_module(data: &[u8]) {
    let mut parts = data.splitn(2, |b| *b == 0xFF);
    let manifest = parts.next().and_then(|m| Manifest::from_json(std::str::from_utf8(m).ok()?).ok());
    let mut module = parts.next().unwrap_or(&[]).to_vec();
    efevm::binary::seal(&mut module);
    if let (Some(manifest), Ok(module)) = (manifest, efevm::Module::decode(&module)) {
        let _ = check_module(&manifest, &module);
    }
}

fn resolve_all(data: &[u8]) {
    let manifests: Vec<Manifest> = data
        .split(|b| *b == 0xFF)
        .take(16)
        .filter_map(|part| Manifest::from_json(std::str::from_utf8(part).ok()?).ok())
        .collect();
    for m in &manifests {
        assert_eq!(Manifest::from_json(&m.to_json()).as_ref(), Ok(m), "manifest round trip");
    }
    let candidates: Vec<Candidate<'_>> =
        manifests.iter().map(|m| Candidate { id: &m.id, version: &m.version, dependencies: &m.dependencies }).collect();
    let loaded: Vec<_> = manifests.first().map(|m| ("loaded", &m.version)).into_iter().collect();
    let result = resolve(&candidates, &loaded);
    assert_eq!(result.order.len() + result.problems.len(), candidates.len(), "a candidate is lost or listed twice");
    // Dependencies come before their dependents.
    for (at, &i) in result.order.iter().enumerate() {
        for dep in candidates[i].dependencies {
            if !result.order[..at].iter().any(|&j| candidates[j].id == dep.id) {
                assert!(loaded.iter().any(|(id, _)| *id == dep.id), "{} loads before {}", candidates[i].id, dep.id);
            }
        }
    }
}

/// `bytes` with the two CRCs of the 7z signature header made to match, and the header ending at
/// the end of the file.
fn sealed(bytes: &[u8]) -> Vec<u8> {
    let mut v = bytes.to_vec();
    if v.len() < 33 {
        return v;
    }
    v[..7].copy_from_slice(b"7z\xBC\xAF\x27\x1C\x00");
    let rest = v.len() as u64 - 32;
    let offset = u64::from_le_bytes(v[12..20].try_into().expect("8 bytes")) % rest;
    v[12..20].copy_from_slice(&offset.to_le_bytes());
    v[20..28].copy_from_slice(&(rest - offset).to_le_bytes());
    let header_crc = crc32fast::hash(&v[32 + offset as usize..]);
    v[28..32].copy_from_slice(&header_crc.to_le_bytes());
    let start_crc = crc32fast::hash(&v[12..32]);
    v[8..12].copy_from_slice(&start_crc.to_le_bytes());
    v
}
