use super::*;
use efa::asm::{AsmOptions, MemSource};
use efevm::api::{ApiIndex, NamespaceInfo};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

static N: AtomicU32 = AtomicU32::new(0);

fn temp() -> PathBuf {
    let p = std::env::temp_dir().join(format!("efe-cache-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&p);
    p
}

fn cache(dir: &std::path::Path) -> ScriptCache {
    ScriptCache::new(CacheConfig { disk: CacheDir::Path(dir.to_path_buf()), ..CacheConfig::default() })
}

fn index(extra: bool) -> ApiIndex {
    let mut i = ApiIndex::default();
    if extra {
        i.namespaces.push(NamespaceInfo { name: "game".into(), version: 1, owner: "t".into(), doc: String::new() });
    }
    i
}

const MAIN: &str = "use \"lib.efa\" as l\nexport fn main() -> i64 {\n    reg x\n    i64.add x, x, l.LIMIT\n    ret x\n}\n";

fn files(limit: u32) -> MemSource {
    MemSource::new().with("main.efa", MAIN).with("lib.efa", &format!("pub const LIMIT = {limit}\n"))
}

fn compile(c: &mut ScriptCache, f: &MemSource, api: &ApiIndex) -> Result<(Module, Vec<u8>), efa::asm::Diagnostics> {
    c.compile("test game", "main.efa", f, api, &AsmOptions::default())
}

fn module_bytes() -> Vec<u8> {
    efa::asm::assemble("export fn main() -> i64 {\n    reg x\n    ret x\n}\n", "a.efa").unwrap().encode()
}

#[test]
fn decode_memory_hit() {
    let mut c = ScriptCache::new(CacheConfig { disk: CacheDir::Off, ..CacheConfig::default() });
    let b = module_bytes();
    c.decode(&b).unwrap();
    c.decode(&b).unwrap();
    let s = c.stats();
    assert_eq!((s.decodes, s.mem_hits, s.mem_misses), (1, 1, 1));
    c.clear_memory();
    c.decode(&b).unwrap();
    assert_eq!(c.stats().decodes, 2);
}

#[test]
fn memory_off_decodes_every_time() {
    let mut c = ScriptCache::new(CacheConfig { disk: CacheDir::Off, memory: false, ..CacheConfig::default() });
    let b = module_bytes();
    c.decode(&b).unwrap();
    c.decode(&b).unwrap();
    assert_eq!(c.stats().decodes, 2);
    assert_eq!(c.stats().mem_hits, 0);
}

#[test]
fn decode_error_is_not_cached() {
    let mut c = ScriptCache::new(CacheConfig { disk: CacheDir::Off, ..CacheConfig::default() });
    assert!(c.decode(b"nonsense").is_err());
    assert!(c.decode(b"nonsense").is_err());
    assert_eq!(c.stats().decodes, 2);
}

#[test]
fn disk_miss_write_then_hit_in_a_second_cache() {
    let dir = temp();
    let api = index(false);
    let f = files(100);
    let mut a = cache(&dir);
    let (m1, b1) = compile(&mut a, &f, &api).unwrap();
    let s = a.stats();
    assert_eq!((s.compiles, s.disk_misses, s.disk_writes, s.disk_hits), (1, 1, 1, 0));
    assert_eq!(a.disk_dir(), Some(dir.as_path()));
    let mut b = cache(&dir);
    let (m2, b2) = compile(&mut b, &f, &api).unwrap();
    let s = b.stats();
    assert_eq!((s.compiles, s.disk_hits, s.disk_misses), (0, 1, 0));
    assert_eq!(b1, b2);
    assert_eq!(m1.encode(), m2.encode());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn editing_a_used_file_misses() {
    let dir = temp();
    let api = index(false);
    let mut a = cache(&dir);
    compile(&mut a, &files(100), &api).unwrap();
    let mut b = cache(&dir);
    let (_, bytes) = compile(&mut b, &files(200), &api).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits), (1, 0));
    // the edited program is what the cache now holds
    let mut c = cache(&dir);
    let (_, again) = compile(&mut c, &files(200), &api).unwrap();
    assert_eq!(c.stats().compiles, 0);
    assert_eq!(bytes, again);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn different_api_index_misses() {
    let dir = temp();
    let f = files(100);
    let mut a = cache(&dir);
    compile(&mut a, &f, &index(false)).unwrap();
    let mut b = cache(&dir);
    compile(&mut b, &f, &index(true)).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits), (1, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

fn find_ext(dir: &std::path::Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for sub in std::fs::read_dir(dir.join("efa").join(format!("v{CACHE_FORMAT}"))).unwrap().flatten() {
        for f in std::fs::read_dir(sub.path()).unwrap().flatten() {
            if f.path().extension().is_some_and(|e| e == ext) {
                out.push(f.path());
            }
        }
    }
    out
}

#[test]
fn corrupt_efvm_recompiles() {
    let dir = temp();
    let api = index(false);
    let f = files(100);
    let mut a = cache(&dir);
    compile(&mut a, &f, &api).unwrap();
    for p in find_ext(&dir, "efvm") {
        std::fs::write(p, b"garbage").unwrap();
    }
    let mut b = cache(&dir);
    compile(&mut b, &f, &api).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits, b.stats().disk_misses), (1, 0, 1));
    let mut c = cache(&dir);
    compile(&mut c, &f, &api).unwrap();
    assert_eq!(c.stats().compiles, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_module_that_still_decodes_recompiles() {
    let (dir, other) = (temp(), temp());
    let api = index(false);
    let (_, good) = compile(&mut cache(&dir), &files(100), &api).unwrap();
    compile(&mut cache(&other), &files(200), &api).unwrap();
    // a valid module of the same API, but not the one this entry was written with
    let wrong = std::fs::read(&find_ext(&other, "efvm")[0]).unwrap();
    assert!(Module::decode(&wrong).is_ok() && wrong != good);
    std::fs::write(&find_ext(&dir, "efvm")[0], &wrong).unwrap();
    let mut b = cache(&dir);
    let (_, bytes) = compile(&mut b, &files(100), &api).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits), (1, 0));
    assert_eq!(bytes, good);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other);
}

#[test]
fn stricter_limits_do_not_hit_a_looser_entry() {
    let dir = temp();
    let api = index(false);
    let f = files(100);
    compile(&mut cache(&dir), &f, &api).unwrap();
    let mut b = cache(&dir);
    let strict = AsmOptions { max_use_depth: Some(0), ..AsmOptions::default() };
    assert!(b.compile("test game", "main.efa", &f, &api, &strict).is_err());
    assert_eq!(b.stats().disk_hits, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn truncated_deps_miss() {
    let dir = temp();
    let api = index(false);
    let f = files(100);
    let mut a = cache(&dir);
    compile(&mut a, &f, &api).unwrap();
    // keep the header (with the right module hash), drop every file line
    for p in find_ext(&dir, "deps") {
        let header = std::fs::read_to_string(&p).unwrap().lines().next().unwrap().to_string();
        std::fs::write(p, header + "\n").unwrap();
    }
    // lib.efa changed, but the forged list names nothing: it must not be a hit
    let mut b = cache(&dir);
    compile(&mut b, &files(200), &api).unwrap();
    assert_eq!(b.stats().disk_hits, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failed_compile_is_not_cached() {
    let dir = temp();
    let mut a = cache(&dir);
    let f = MemSource::new().with("main.efa", "this is not efa\n");
    assert!(a.compile("g", "main.efa", &f, &index(false), &AsmOptions::default()).is_err());
    assert_eq!(a.stats().disk_writes, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn size_cap_evicts_oldest_pairs() {
    let dir = temp();
    let api = index(false);
    let multi = |n: u32| MemSource::new().with(&format!("m{n}.efa"), MAIN).with("lib.efa", "pub const LIMIT = 5\n");
    let run = |c: &mut ScriptCache, n: u32| c.compile("g", &format!("m{n}.efa"), &multi(n), &api, &AsmOptions::default()).map(|_| ());
    let mut a = cache(&dir);
    for n in [1, 2, 3] {
        run(&mut a, n).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert_eq!(find_ext(&dir, "efvm").len(), 3);
    let total: u64 = ["efvm", "deps"].iter().flat_map(|e| find_ext(&dir, e)).map(|p| std::fs::metadata(p).unwrap().len()).sum();
    let mut b =
        ScriptCache::new(CacheConfig { disk: CacheDir::Path(dir.clone()), max_disk_bytes: total * 2 / 3 + 1, ..CacheConfig::default() });
    run(&mut b, 3).unwrap();
    assert!(b.stats().disk_evicted >= 1);
    assert_eq!(b.stats().compiles, 0, "the newest pair survived");
    assert!(find_ext(&dir, "efvm").len() < 3);
    assert_eq!(find_ext(&dir, "efvm").len(), find_ext(&dir, "deps").len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn old_format_dirs_are_removed() {
    let dir = temp();
    let old = dir.join("efa").join("v0").join("ab");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("x.efvm"), b"x").unwrap();
    let mut a = cache(&dir);
    compile(&mut a, &files(1), &index(false)).unwrap();
    assert!(!dir.join("efa").join("v0").exists());
    assert!(dir.join("efa").join(format!("v{CACHE_FORMAT}")).exists());
    a.clear_disk().unwrap();
    assert!(!dir.join("efa").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn off_has_no_disk() {
    let mut a = ScriptCache::new(CacheConfig { disk: CacheDir::Off, ..CacheConfig::default() });
    compile(&mut a, &files(1), &index(false)).unwrap();
    assert_eq!((a.stats().compiles, a.stats().disk_writes), (1, 0));
    assert!(a.disk_dir().is_none());
}

#[test]
fn game_names_are_sanitised() {
    assert_eq!(disk::files::sanitize("My Game/1"), "My_Game_1");
}

/// Runs `damage` on a fresh entry and expects a recompile that leaves a good entry behind.
fn recompiles_after(damage: impl Fn(&std::path::Path)) {
    let dir = temp();
    let api = index(false);
    let f = files(100);
    let (_, good) = compile(&mut cache(&dir), &f, &api).unwrap();
    damage(&dir);
    let mut b = cache(&dir);
    let (_, bytes) = compile(&mut b, &f, &api).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits, b.stats().disk_misses), (1, 0, 1));
    assert_eq!(bytes, good);
    let mut c = cache(&dir);
    compile(&mut c, &f, &api).unwrap();
    assert_eq!(c.stats().compiles, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_deps_recompile() {
    recompiles_after(|dir| std::fs::write(&find_ext(dir, "deps")[0], [0xff, 0xfe, 0]).unwrap());
}

#[test]
fn oversized_entries_are_misses() {
    for (ext, limit) in [("efvm", MAX_MODULE_BYTES), ("deps", MAX_DEPS_BYTES)] {
        recompiles_after(|dir| {
            let f = std::fs::OpenOptions::new().write(true).open(&find_ext(dir, ext)[0]).unwrap();
            f.set_len(limit + 1).unwrap();
        });
    }
}

#[test]
fn a_disk_that_cannot_be_written_is_only_a_miss() {
    let dir = temp();
    std::fs::write(&dir, b"a file where the directory should be").unwrap();
    let mut a = cache(&dir);
    compile(&mut a, &files(100), &index(false)).unwrap();
    compile(&mut a, &files(100), &index(false)).unwrap();
    assert_eq!((a.stats().compiles, a.stats().disk_writes, a.stats().disk_hits), (2, 0, 0));
    let _ = std::fs::remove_file(&dir);
}

#[test]
fn another_compiler_build_misses() {
    let dir = temp();
    let api = index(false);
    let f = files(100);
    compile(&mut cache(&dir), &f, &api).unwrap();
    let mut b = cache(&dir);
    b.compiler = "another build";
    compile(&mut b, &f, &api).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits), (1, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- the user-storage backend ----

use efeengine_platform::Bytes;
use efeengine_platform::fs::{Key, MemoryStorage, UserStorage};
use std::sync::Arc;

fn contents(store: &MemoryStorage) -> Vec<(Key, Bytes)> {
    let entries = store.list(None).unwrap().wait().unwrap();
    entries.into_iter().map(|e| (e.key.clone(), store.read(&e.key).unwrap().wait().unwrap())).collect()
}

/// A cache as after a boot: everything below `efa/` of `store` is prewarmed.
fn booted(store: &Arc<MemoryStorage>, max_disk_bytes: u64) -> ScriptCache {
    let mut c = ScriptCache::new(CacheConfig { max_disk_bytes, ..CacheConfig::default() });
    let prefix = Key::parse(STORE_PREFIX).unwrap();
    let prewarmed = contents(store).into_iter().filter(|(k, _)| k.starts_with(&prefix)).collect();
    c.use_store(store.clone(), prewarmed);
    c
}

#[test]
fn store_miss_write_then_verified_hit_after_a_restart() {
    let store = Arc::new(MemoryStorage::new());
    let (api, f) = (index(false), files(100));
    let mut a = booted(&store, 1 << 20);
    let (_, first) = compile(&mut a, &f, &api).unwrap();
    assert_eq!((a.stats().compiles, a.stats().disk_misses, a.stats().disk_writes), (1, 1, 1));
    assert_eq!(contents(&store).len(), 2);

    let mut b = booted(&store, 1 << 20);
    let (_, second) = compile(&mut b, &f, &api).unwrap();
    assert_eq!((b.stats().compiles, b.stats().disk_hits), (0, 1));
    assert_eq!(first, second);

    // A changed dependency is verified as on disk.
    let mut c = booted(&store, 1 << 20);
    compile(&mut c, &files(200), &api).unwrap();
    assert_eq!((c.stats().compiles, c.stats().disk_hits), (1, 0));
}

#[test]
fn damaged_store_entries_are_recompiled_and_replaced() {
    let (api, f) = (index(false), files(100));
    for damaged in ["efvm", "deps"] {
        for truncate in [false, true] {
            let store = Arc::new(MemoryStorage::new());
            compile(&mut booted(&store, 1 << 20), &f, &api).unwrap();
            let (key, value) = contents(&store).into_iter().find(|(k, _)| k.as_str().ends_with(damaged)).unwrap();
            let mut value = value.to_vec();
            if truncate {
                value.truncate(3);
            } else {
                *value.last_mut().unwrap() ^= 1;
            }
            store.write(&key, value.into()).unwrap();

            let mut c = booted(&store, 1 << 20);
            compile(&mut c, &f, &api).unwrap();
            assert_eq!((c.stats().compiles, c.stats().disk_hits, c.stats().disk_writes), (1, 0, 1), "{damaged} {truncate}");
            let mut again = booted(&store, 1 << 20);
            compile(&mut again, &f, &api).unwrap();
            assert_eq!(again.stats().disk_hits, 1, "{damaged} {truncate}");
        }
    }
}

#[test]
fn store_is_bounded_and_only_its_own_keys_are_touched() {
    let store = Arc::new(MemoryStorage::new());
    let save = Key::parse("saves/slot").unwrap();
    store.write(&save, b"player".to_vec().into()).unwrap();
    let stale = Key::parse("efa/v0/aa/old.efvm").unwrap();
    store.write(&stale, b"old".to_vec().into()).unwrap();
    let api = index(false);
    let size = |store: &MemoryStorage| contents(store).iter().filter(|(k, _)| k != &save).map(|(_, v)| v.len() as u64).sum::<u64>();

    let mut probe = booted(&store, 1 << 20);
    assert!(store.read(&stale).unwrap().wait().is_err(), "another format is deleted at boot");
    compile(&mut probe, &files(1), &api).unwrap();
    let one = size(&store);

    let cap = one * 2 + one / 2;
    let mut c = booted(&store, cap);
    for limit in 2..6 {
        compile(&mut c, &files(limit), &api).unwrap();
        assert!(size(&store) <= cap, "{} > {cap}", size(&store));
    }
    // `files(n)` differ only in the dependency, so they share one key and replace each other; other
    // roots are what fill the store.
    for name in ["a.efa", "b.efa", "c.efa"] {
        let f = MemSource::new().with(name, "export fn main() {\n    ret\n}\n");
        c.compile("g", name, &f, &api, &AsmOptions::default()).unwrap();
        assert!(size(&store) <= cap, "{} > {cap}", size(&store));
    }
    assert!(c.stats().disk_evicted > 0);
    // A smaller cap is enforced at boot.
    booted(&store, one);
    assert!(size(&store) <= one);

    let mut c = booted(&store, cap);
    compile(&mut c, &files(9), &api).unwrap();
    c.clear_disk().unwrap();
    assert_eq!(size(&store), 0);
    assert_eq!(&*store.read(&save).unwrap().wait().unwrap(), b"player");
}

#[test]
fn a_failing_or_disabled_store_only_misses() {
    let (api, f) = (index(false), files(100));
    let store = Arc::new(MemoryStorage::with_quota(1));
    let mut c = booted(&store, 1 << 20);
    compile(&mut c, &f, &api).unwrap();
    c.clear_memory();
    assert!(contents(&store).is_empty());

    let store = Arc::new(MemoryStorage::new());
    let mut off = ScriptCache::new(CacheConfig { disk: CacheDir::Off, ..CacheConfig::default() });
    off.use_store(store.clone(), Vec::new());
    compile(&mut off, &f, &api).unwrap();
    assert!(contents(&store).is_empty());
    assert_eq!(off.stats().disk_misses, 0);
}
