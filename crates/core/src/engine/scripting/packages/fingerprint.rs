//! Behavioral fingerprint for deciding whether a rebuilt dependent folder mod needs to reload.
//!
//! Covers everything that can change runtime behavior even when `module.efvm` bytes are identical:
//! module bytes, ordered explicit system declarations, Buke runtime metadata (`module.roots`),
//! manifest/interface/component metadata (`id`, `version`, `api_version`, `game`, dependencies,
//! canonical `[meta]`), and policy inputs (requested permissions and `user_provided`).
//! Non-behavioral metadata such as descriptions, authors, licenses and unhandled assets are
//! excluded so asset-only or doc-only changes do not restart an otherwise identical instance.

use efemod::{Manifest, SystemKind};
use efevm::api::json::Value;

use super::Built;
use crate::engine::scripting::types::PackageInfo;

/// 32-byte blake3 digest of a package's behavioral inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BehavioralFingerprint([u8; 32]);

fn hash_bytes(h: &mut blake3::Hasher, bytes: &[u8]) {
    h.update(&(bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

fn hash_str(h: &mut blake3::Hasher, s: &str) {
    hash_bytes(h, s.as_bytes());
}

fn hash_opt_str(h: &mut blake3::Hasher, s: Option<&str>) {
    match s {
        None => {
            h.update(&[0]);
        }
        Some(v) => {
            h.update(&[1]);
            hash_str(h, v);
        }
    }
}

fn hash_json_canonical(h: &mut blake3::Hasher, v: &Value) {
    match v {
        Value::Null => {
            h.update(&[0]);
        }
        Value::Bool(b) => {
            h.update(&[1, u8::from(*b)]);
        }
        Value::Num(n) => {
            h.update(&[2]);
            hash_str(h, n);
        }
        Value::Str(s) => {
            h.update(&[3]);
            hash_str(h, s);
        }
        Value::Arr(items) => {
            h.update(&[4]);
            h.update(&(items.len() as u64).to_le_bytes());
            for item in items {
                hash_json_canonical(h, item);
            }
        }
        Value::Obj(entries) => {
            h.update(&[5]);
            let mut sorted: Vec<(&str, &Value)> = entries.iter().map(|(k, val)| (k.as_str(), val)).collect();
            sorted.sort_unstable_by(|a, b| a.0.cmp(b.0));
            h.update(&(sorted.len() as u64).to_le_bytes());
            for (k, val) in sorted {
                hash_str(h, k);
                hash_json_canonical(h, val);
            }
        }
    }
}

/// Computes the behavioral fingerprint for `manifest`, encoded `module_bytes`, optional
/// `module.roots`, and `user_provided` flag.
pub(crate) fn behavioral_fingerprint(
    manifest: &Manifest,
    module_bytes: &[u8],
    roots: Option<&[u8]>,
    user_provided: bool,
) -> BehavioralFingerprint {
    let mut h = blake3::Hasher::new();
    h.update(b"efe-behavioral-fp-v1\0");

    // 1. Encoded EFVM module (bytecode, exports, imports, events, interface, API hash, names).
    hash_bytes(&mut h, module_bytes);

    // 2. Explicit system declarations in exact declaration order (order and explicit `Hybrid` matter).
    h.update(&(manifest.systems.len() as u64).to_le_bytes());
    for s in &manifest.systems {
        hash_str(&mut h, &s.export);
        let kind = match s.kind {
            SystemKind::Frame => 0u8,
            SystemKind::Entity => 1u8,
        };
        let side = match s.side {
            efemod::Side::Server => 0u8,
            efemod::Side::Client => 1u8,
            efemod::Side::Hybrid => 2u8,
        };
        h.update(&[kind, side]);
    }

    // 3. Buke runtime metadata (`module.roots`: BKRM v1/v2 root maps, dispatcher, targets, digest).
    match roots {
        None => {
            h.update(&[0]);
        }
        Some(bytes) => {
            h.update(&[1]);
            hash_bytes(&mut h, bytes);
        }
    }

    // 4. Relevant manifest, interface and component metadata.
    hash_str(&mut h, &manifest.id);
    hash_str(&mut h, &manifest.version.to_string());
    h.update(&manifest.api_version.to_le_bytes());
    hash_opt_str(&mut h, manifest.game.as_deref());

    let mut deps: Vec<(&str, String)> = manifest.dependencies.iter().map(|d| (d.id.as_str(), d.req.to_string())).collect();
    deps.sort();
    h.update(&(deps.len() as u64).to_le_bytes());
    for (id, req) in deps {
        hash_str(&mut h, id);
        hash_str(&mut h, &req);
    }

    match &manifest.meta {
        None => {
            h.update(&[0]);
        }
        Some(meta) => {
            h.update(&[1]);
            hash_json_canonical(&mut h, meta);
        }
    }

    // 5. Policy inputs (requested permissions and `user_provided`, which clears `jit`).
    let mut ns: Vec<&str> = manifest.permissions.namespaces.iter().map(String::as_str).collect();
    ns.sort_unstable();
    h.update(&(ns.len() as u64).to_le_bytes());
    for n in ns {
        hash_str(&mut h, n);
    }
    match manifest.permissions.budget {
        None => {
            h.update(&[0]);
        }
        Some(b) => {
            h.update(&[1]);
            h.update(&b.to_le_bytes());
        }
    }
    match manifest.permissions.memory_pages {
        None => {
            h.update(&[0]);
        }
        Some(p) => {
            h.update(&[1]);
            h.update(&p.to_le_bytes());
        }
    }
    // Every field by name: a new permission does not compile until it is part of the fingerprint.
    let efemod::ShaderPermissions { vertex, fragment, compute, loops, textures } = manifest.permissions.shader;
    h.update(&[vertex, fragment, compute, loops, textures, manifest.permissions.native].map(u8::from));
    match &manifest.native {
        None => {
            h.update(&[0]);
        }
        Some(n) => {
            h.update(&[1]);
            h.update(&n.abi.to_le_bytes());
            h.update(&[u8::from(n.required), u8::from(n.has_fallback)]);
            hash_str(&mut h, &n.descriptor_hash);
            h.update(&(n.platforms.len() as u64).to_le_bytes());
            for p in &n.platforms {
                hash_str(&mut h, &p.target);
                hash_str(&mut h, &p.hash);
                h.update(&p.size.to_le_bytes());
            }
        }
    }
    h.update(&[u8::from(user_provided)]);

    BehavioralFingerprint(*h.finalize().as_bytes())
}

/// Fingerprint of a newly built candidate package with its effective `user_provided` flag.
pub(crate) fn built_fingerprint(b: &Built, user_provided: bool) -> BehavioralFingerprint {
    behavioral_fingerprint(&b.pkg.manifest, &b.pkg.module_bytes, b.pkg.roots.as_deref(), user_provided)
}

/// Fingerprint of an already loaded package snapshot.
pub(crate) fn package_fingerprint(info: &PackageInfo) -> BehavioralFingerprint {
    behavioral_fingerprint(&info.manifest, &info.retained.module_bytes, info.retained.roots.as_deref(), info.user_provided)
}

#[cfg(test)]
mod tests {
    use super::*;
    use efemod::{Dependency, Side, SystemDecl, Version};

    fn base_manifest() -> Manifest {
        Manifest::new("demo", Version::new(1, 0, 0))
    }

    #[test]
    fn fingerprint_tracks_behavior_and_ignores_doc_and_key_order() {
        let m = base_manifest();
        let base = behavioral_fingerprint(&m, b"mod-v1", Some(b"roots-v1"), false);

        // Non-behavioral manifest fields do not change the fingerprint.
        let mut doc = m.clone();
        doc.name = Some("Demo Mod".into());
        doc.description = Some("Updated description".into());
        doc.authors = vec!["Alice".into()];
        doc.license = Some("MIT".into());
        assert_eq!(behavioral_fingerprint(&doc, b"mod-v1", Some(b"roots-v1"), false), base);

        // Module bytes change the fingerprint.
        assert_ne!(behavioral_fingerprint(&m, b"mod-v2", Some(b"roots-v1"), false), base);

        // Buke roots change the fingerprint.
        assert_ne!(behavioral_fingerprint(&m, b"mod-v1", Some(b"roots-v2"), false), base);
        assert_ne!(behavioral_fingerprint(&m, b"mod-v1", None, false), base);

        // Systems (presence, side, kind, order) change the fingerprint.
        let mut s_srv = m.clone();
        s_srv.systems.push(SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Server });
        let mut s_cli = m.clone();
        s_cli.systems.push(SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Client });
        let mut s_hyb = m.clone();
        s_hyb.systems.push(SystemDecl { export: "tick".into(), kind: SystemKind::Frame, side: Side::Hybrid });
        let mut s_ent = m.clone();
        s_ent.systems.push(SystemDecl { export: "tick".into(), kind: SystemKind::Entity, side: Side::Server });
        let fp_srv = behavioral_fingerprint(&s_srv, b"mod-v1", Some(b"roots-v1"), false);
        assert_ne!(fp_srv, base);
        assert_ne!(fp_srv, behavioral_fingerprint(&s_cli, b"mod-v1", Some(b"roots-v1"), false));
        assert_ne!(fp_srv, behavioral_fingerprint(&s_hyb, b"mod-v1", Some(b"roots-v1"), false));
        assert_ne!(fp_srv, behavioral_fingerprint(&s_ent, b"mod-v1", Some(b"roots-v1"), false));

        let mut ord1 = m.clone();
        ord1.systems = vec![
            SystemDecl { export: "a".into(), kind: SystemKind::Frame, side: Side::Server },
            SystemDecl { export: "b".into(), kind: SystemKind::Frame, side: Side::Client },
        ];
        let mut ord2 = ord1.clone();
        ord2.systems.reverse();
        assert_ne!(
            behavioral_fingerprint(&ord1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&ord2, b"mod-v1", Some(b"roots-v1"), false),
        );

        // Version, api_version, game and user_provided change the fingerprint.
        let mut ver = m.clone();
        ver.version = Version::new(1, 0, 1);
        assert_ne!(behavioral_fingerprint(&ver, b"mod-v1", Some(b"roots-v1"), false), base);
        let mut api = m.clone();
        api.api_version = 2;
        assert_ne!(behavioral_fingerprint(&api, b"mod-v1", Some(b"roots-v1"), false), base);
        let mut game = m.clone();
        game.game = Some("arena".into());
        assert_ne!(behavioral_fingerprint(&game, b"mod-v1", Some(b"roots-v1"), false), base);
        assert_ne!(behavioral_fingerprint(&m, b"mod-v1", Some(b"roots-v1"), true), base);

        // Dependencies are order-insensitive, content-sensitive.
        let mut d1 = m.clone();
        d1.dependencies = vec![
            Dependency { id: "a".into(), req: "^1.0.0".parse().unwrap() },
            Dependency { id: "b".into(), req: "^2.0.0".parse().unwrap() },
        ];
        let mut d2 = d1.clone();
        d2.dependencies.reverse();
        assert_eq!(
            behavioral_fingerprint(&d1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&d2, b"mod-v1", Some(b"roots-v1"), false),
        );
        let mut d3 = d1.clone();
        d3.dependencies[0].req = "^1.1.0".parse().unwrap();
        assert_ne!(
            behavioral_fingerprint(&d1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&d3, b"mod-v1", Some(b"roots-v1"), false),
        );

        // Permissions are namespace-order-insensitive, field-sensitive.
        let mut p1 = m.clone();
        p1.permissions.namespaces = vec!["engine.time".into(), "engine.log".into()];
        let mut p2 = p1.clone();
        p2.permissions.namespaces.reverse();
        assert_eq!(
            behavioral_fingerprint(&p1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&p2, b"mod-v1", Some(b"roots-v1"), false),
        );
        let mut p3 = p1.clone();
        p3.permissions.budget = Some(500);
        assert_ne!(
            behavioral_fingerprint(&p1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&p3, b"mod-v1", Some(b"roots-v1"), false),
        );
        let mut p4 = p1.clone();
        p4.permissions.shader.fragment = true;
        assert_ne!(
            behavioral_fingerprint(&p1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&p4, b"mod-v1", Some(b"roots-v1"), false),
        );

        let mut p5 = p4.clone();
        p5.permissions.shader.textures = true;
        assert_ne!(
            behavioral_fingerprint(&p4, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&p5, b"mod-v1", Some(b"roots-v1"), false),
        );

        // Meta JSON is object-key-order-insensitive, value-sensitive.
        let mut meta1 = m.clone();
        meta1.meta = Some(Value::Obj(vec![("a".into(), Value::Num("1".into())), ("b".into(), Value::Bool(true))]));
        let mut meta2 = m.clone();
        meta2.meta = Some(Value::Obj(vec![("b".into(), Value::Bool(true)), ("a".into(), Value::Num("1".into()))]));
        let mut meta3 = m.clone();
        meta3.meta = Some(Value::Obj(vec![("a".into(), Value::Num("2".into())), ("b".into(), Value::Bool(true))]));
        assert_eq!(
            behavioral_fingerprint(&meta1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&meta2, b"mod-v1", Some(b"roots-v1"), false),
        );
        assert_ne!(
            behavioral_fingerprint(&meta1, b"mod-v1", Some(b"roots-v1"), false),
            behavioral_fingerprint(&meta3, b"mod-v1", Some(b"roots-v1"), false),
        );
    }
}
