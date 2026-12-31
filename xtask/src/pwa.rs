//! PWA step of the web build (docs/PWA_PLAN.md P1.3): `asset-manifest.json` for `dist/<example>/`
//! and the `BUILD_HASH` stamp in `sw.js`. `scripts/web.py` does the same, byte for byte.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::util::step;

const MANIFEST: &str = "asset-manifest.json";
const PLACEHOLDER: &str = "__EFE_BUILD_HASH__";
const VARIANTS: [&str; 2] = ["mt", "st"];
/// Top-level files that are not precached: the workers (the browser fetches them itself; a host that
/// damages the fallback must not stop sw.js from installing), the manifest itself, and `_headers`
/// (host configuration; hosts that read it do not serve it).
const EXCLUDED: &[&str] = &["sw.js", "coi-serviceworker.min.js", MANIFEST, "_headers"];

/// Writes `out/asset-manifest.json` and stamps its build hash into `out/sw.js`. Call it after
/// every other file is in place. Returns the build hash.
pub fn finalize(out: &Path) -> Result<String> {
    let (mut files, mut sizes) = (BTreeMap::new(), BTreeMap::new());
    hash_tree(out, "", &mut files, &mut sizes)?;
    let build = build_hash(&files);
    let path = out.join(MANIFEST);
    fs::write(&path, manifest_json(&build, &files, &sizes)).with_context(|| format!("writing {}", path.display()))?;
    let sw = out.join("sw.js");
    if sw.is_file() {
        let text = fs::read_to_string(&sw).with_context(|| format!("reading {}", sw.display()))?;
        fs::write(&sw, text.replace(PLACEHOLDER, &build)).with_context(|| format!("writing {}", sw.display()))?;
    }
    step(format!("PWA: {MANIFEST} ({} files), build {}", files.len(), &build[..12]));
    Ok(build)
}

/// `relative/path` (always `/`) -> SHA-256, and -> size in bytes, of every precached file below `dir`.
fn hash_tree(dir: &Path, prefix: &str, files: &mut BTreeMap<String, String>, sizes: &mut BTreeMap<String, usize>) -> Result<()> {
    for e in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let e = e?;
        let path = e.path();
        let name = e.file_name();
        let name = name.to_str().with_context(|| format!("not a UTF-8 file name: {}", path.display()))?;
        let rel = format!("{prefix}{name}");
        if path.is_dir() {
            hash_tree(&path, &format!("{rel}/"), files, sizes)?;
        } else if !EXCLUDED.contains(&rel.as_str()) {
            let data = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            sizes.insert(rel.clone(), data.len());
            files.insert(rel, sha256_hex(&data));
        }
    }
    Ok(())
}

/// SHA-256 over `path NUL hash LF` of every entry, in path order.
fn build_hash(files: &BTreeMap<String, String>) -> String {
    let text: String = files.iter().map(|(p, h)| format!("{p}\0{h}\n")).collect();
    sha256_hex(text.as_bytes())
}

pub(crate) fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `files` are the hashes, `sizes` what the boot screen adds up.
fn manifest_json(build: &str, files: &BTreeMap<String, String>, sizes: &BTreeMap<String, usize>) -> String {
    let sizes: Vec<String> = sizes.iter().map(|(p, n)| format!("    {}: {n}", json_string(p))).collect();
    let sizes = sizes.join(",\n");
    let entries: Vec<String> = files.iter().map(|(p, h)| format!("    {}: {}", json_string(p), json_string(h))).collect();
    let variants = variants_json(files);
    format!(
        "{{\n  \"build_hash\": \"{build}\",\n  \"files\": {{\n{}\n  }},\n  \"sizes\": {{\n{sizes}\n  }},\n  \"variants\": {variants}\n}}\n",
        entries.join(",\n")
    )
}

/// The files that belong to one variant only (`pkg/<variant>/`); every other file is common.
fn variants_json(files: &BTreeMap<String, String>) -> String {
    let lists: Vec<String> = VARIANTS
        .iter()
        .filter_map(|variant| {
            let prefix = format!("pkg/{variant}/");
            let paths: Vec<String> = files.keys().filter(|p| p.starts_with(&prefix)).map(|p| format!("      {}", json_string(p))).collect();
            (!paths.is_empty()).then(|| format!("    \"{variant}\": [\n{}\n    ]", paths.join(",\n")))
        })
        .collect();
    if lists.is_empty() { "{}".into() } else { format!("{{\n{}\n  }}", lists.join(",\n")) }
}

/// SHA-256 (FIPS 180-4) as lowercase hex. Written here to keep xtask's dependencies small.
fn sha256_hex(data: &[u8]) -> String {
    #[rustfmt::skip]
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let [a, b, c, d, e, f, g, last] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = last.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            v = [t1.wrapping_add(s0).wrapping_add(maj), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A fresh directory under the system temp dir, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str, files: &[(&str, &str)]) -> Dir {
            let dir = std::env::temp_dir().join(format!("xtask-pwa-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for (name, text) in files {
                let p = dir.join(name);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, text).unwrap();
            }
            Dir(dir)
        }

        fn read(&self, name: &str) -> String {
            fs::read_to_string(self.0.join(name)).unwrap()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const SW: &str = "const BUILD_HASH = \"__EFE_BUILD_HASH__\";\n";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const FILES: &[(&str, &str)] =
        &[("sw.js", SW), ("_headers", "/*\n"), ("coi-serviceworker.min.js", "x"), ("pkg/g_bg.wasm", "wasm"), ("index.html", "abc")];

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), ABC);
        // two blocks
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn writes_the_manifest_and_stamps_the_worker() {
        let d = Dir::new("write", FILES);
        let build = finalize(&d.0).unwrap();
        let json = d.read(MANIFEST);
        assert!(json.contains(&format!("\"build_hash\": \"{build}\"")), "{json}");
        assert!(json.contains(&format!("\"index.html\": \"{ABC}\"")), "{json}");
        // "abc", for the boot screen's total
        assert!(json.contains("\"sizes\": {\n    \"index.html\": 3"), "{json}");
        // sorted by path, subdirectories with `/`
        assert!(json.find("\"index.html\"").unwrap() < json.find("\"pkg/g_bg.wasm\"").unwrap(), "{json}");
        for name in EXCLUDED {
            assert!(!json.contains(&format!("\"{name}\"")), "{name} listed: {json}");
        }
        assert_eq!(d.read("sw.js"), format!("const BUILD_HASH = \"{build}\";\n"));
    }

    #[test]
    fn manifest_lists_the_files_of_each_variant() {
        let d = Dir::new("variants", &[("index.html", "abc"), ("pkg/mt/g.js", "a"), ("pkg/st/g.js", "b"), ("pkg/st/g_bg.wasm", "c")]);
        finalize(&d.0).unwrap();
        let json = d.read(MANIFEST);
        let expected = "  \"variants\": {\n    \"mt\": [\n      \"pkg/mt/g.js\"\n    ],\n    \"st\": [\n      \"pkg/st/g.js\",\n      \
                        \"pkg/st/g_bg.wasm\"\n    ]\n  }\n}\n";
        assert!(json.ends_with(expected), "{json}");
        let single = Dir::new("one-variant", &[("index.html", "abc")]);
        finalize(&single.0).unwrap();
        assert!(single.read(MANIFEST).ends_with("  \"variants\": {}\n}\n"));
    }

    #[test]
    fn build_hash_is_deterministic_and_follows_content() {
        let a = Dir::new("det-a", FILES);
        let reversed: Vec<_> = FILES.iter().rev().copied().collect();
        let b = Dir::new("det-b", &reversed);
        let first = finalize(&a.0).unwrap();
        assert_eq!(finalize(&b.0).unwrap(), first);
        assert_eq!(a.read(MANIFEST), b.read(MANIFEST));
        // running again over its own output changes nothing
        assert_eq!(finalize(&a.0).unwrap(), first);
        // a changed byte or a renamed file gives another build
        fs::write(a.0.join("index.html"), "abd").unwrap();
        let changed = finalize(&a.0).unwrap();
        assert_ne!(changed, first);
        fs::rename(a.0.join("index.html"), a.0.join("main.html")).unwrap();
        assert_ne!(finalize(&a.0).unwrap(), changed);
    }

    #[test]
    fn the_shipped_template_has_the_placeholder_once() {
        let sw = fs::read_to_string(crate::util::engine_root().join("templates/web/sw.js")).unwrap();
        assert_eq!(sw.matches(PLACEHOLDER).count(), 1);
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(json_string("a\"b\\c\n"), "\"a\\\"b\\\\c\\u000a\"");
    }
}
