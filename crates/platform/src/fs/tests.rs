use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use std::result::Result;

use super::{mount, native::*, *};
use crate::ErrorKind;

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!("efe-platform-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl std::ops::Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

fn key(s: &str) -> Key {
    Key::parse(s).unwrap()
}

fn write(store: &dyn UserStorage, k: &str, data: &[u8]) -> Result<(), ErrorKind> {
    store.write(&key(k), data.into()).unwrap().wait().map_err(|e| e.kind)
}

fn read_key(store: &dyn UserStorage, k: &str) -> Result<Vec<u8>, ErrorKind> {
    store.read(&key(k)).unwrap().wait().map(|b| b.to_vec()).map_err(|e| e.kind)
}

fn keys(store: &dyn UserStorage, prefix: Option<&str>) -> Vec<(String, Option<u64>)> {
    let prefix = prefix.map(key);
    let entries = store.list(prefix.as_ref()).unwrap().wait().unwrap();
    entries.into_iter().map(|e| (e.key.to_string(), e.size)).collect()
}

/// The behaviour every user storage shares, so that the backends stay interchangeable.
fn storage_contract(store: &dyn UserStorage) {
    assert_eq!(read_key(store, "a"), Err(ErrorKind::NotFound));
    assert_eq!(keys(store, None), []);
    store.delete(&key("a/b")).unwrap().wait().unwrap();

    write(store, "saves/b", b"22").unwrap();
    write(store, "saves/a/deep", b"1").unwrap();
    write(store, "saves-old", b"").unwrap();
    assert_eq!(read_key(store, "saves/b").unwrap(), b"22");
    assert_eq!(read_key(store, "saves-old").unwrap(), b"");

    let all = [("saves-old".into(), Some(0)), ("saves/a/deep".into(), Some(1)), ("saves/b".into(), Some(2))];
    assert_eq!(keys(store, None), all);
    assert_eq!(keys(store, Some("saves")), all[1..]);
    assert_eq!(keys(store, Some("saves/b")), all[2..]);
    assert_eq!(keys(store, Some("save")), []);
    assert_eq!(store.estimate().unwrap().wait().unwrap().used, 3);

    assert_eq!(write(store, "saves", b"x"), Err(ErrorKind::InvalidPath));
    assert_eq!(write(store, "saves/b/c", b"x"), Err(ErrorKind::InvalidPath));

    // Issued back to back without waiting.
    let requests: Vec<_> = (0..50u8).map(|i| store.write(&key("order"), vec![i].into()).unwrap()).collect();
    let last = store.read(&key("order")).unwrap();
    requests.into_iter().for_each(|r| r.wait().unwrap());
    assert_eq!(&*last.wait().unwrap(), [49]);

    store.delete(&key("saves/a/deep")).unwrap().wait().unwrap();
    assert_eq!(read_key(store, "saves/a/deep"), Err(ErrorKind::NotFound));
    // The emptied directory's name can be used for a file.
    write(store, "saves/a", b"now a file").unwrap();
    store.flush().unwrap().wait().unwrap();
}

#[test]
fn memory_storage_contract() {
    storage_contract(&MemoryStorage::new());
}

#[test]
fn dir_storage_contract() {
    let dir = TempDir::new();
    let root = dir.join("not/yet/created");
    storage_contract(&DirStorage::new(root.clone()).unwrap());
    // It persisted, and no temporary file is left.
    let store = DirStorage::new(root.clone()).unwrap();
    assert_eq!(read_key(&store, "saves/a").unwrap(), b"now a file");
    assert_eq!(read_dir(&root.join("saves")).unwrap(), [root.join("saves/a"), root.join("saves/b")]);
}

#[test]
fn quota_errors_reach_the_caller() {
    let store = MemoryStorage::with_quota(4);
    write(&store, "a", b"123").unwrap();
    assert_eq!(write(&store, "b", b"45"), Err(ErrorKind::QuotaExceeded));
    assert_eq!(write(&store, "a", b"1234"), Ok(()));
    assert_eq!(read_key(&store, "b"), Err(ErrorKind::NotFound));
}

#[test]
fn dropping_a_store_finishes_its_writes() {
    let dir = TempDir::new();
    let store = DirStorage::new(dir.to_path_buf()).unwrap();
    let pending: Vec<_> = (0..20).map(|i| store.write(&key(&format!("f{i}")), vec![1; 1000].into()).unwrap()).collect();
    drop(store);
    drop(pending);
    assert_eq!(read_dir(&dir).unwrap().len(), 20);
}

#[cfg(unix)]
#[test]
fn dir_storage_refuses_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new();
    let (root, outside) = (dir.join("root"), dir.join("outside"));
    create_dir_all(&root).unwrap();
    create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret"), b"secret").unwrap();
    symlink(&outside, root.join("dirlink")).unwrap();
    symlink(outside.join("secret"), root.join("filelink")).unwrap();
    symlink(outside.join("absent"), root.join("dangling")).unwrap();

    let store = DirStorage::new(root.clone()).unwrap();
    for k in ["dirlink/secret", "filelink", "dangling", "dirlink/new/file"] {
        assert_eq!(write(&store, k, b"x"), Err(ErrorKind::PermissionDenied), "write {k}");
    }
    for k in ["dirlink/secret", "filelink", "dangling"] {
        assert_eq!(read_key(&store, k), Err(ErrorKind::PermissionDenied), "read {k}");
    }
    assert!(store.delete(&key("dirlink/secret")).unwrap().wait().is_err());
    assert_eq!(keys(&store, None), []);
    // Deleting a link removes the link only.
    store.delete(&key("filelink")).unwrap().wait().unwrap();
    assert_eq!(std::fs::read(outside.join("secret")).unwrap(), b"secret");
    assert_eq!(read_dir(&outside).unwrap(), [outside.join("secret")]);

    // The root itself may be reached through a link.
    symlink(&root, dir.join("rootlink")).unwrap();
    let store = DirStorage::new(dir.join("rootlink")).unwrap();
    write(&store, "ok", b"1").unwrap();
    assert_eq!(std::fs::read(root.join("ok")).unwrap(), b"1");
}

#[test]
fn dir_assets() {
    let dir = TempDir::new();
    create_dir_all(&dir.join("art")).unwrap();
    std::fs::write(dir.join("art/a.txt"), "hello").unwrap();
    std::fs::write(dir.join("art/bad.txt"), [0xff, 0xfe]).unwrap();
    let big: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
    std::fs::write(dir.join("big.bin"), &big).unwrap();
    let assets = DirAssets::new(dir.to_path_buf());

    assert_eq!(&*assets.get_str(&key("art/a.txt")).unwrap(), "hello");
    assert_eq!(assets.get_str(&key("art/bad.txt")).unwrap_err().kind, ErrorKind::InvalidData);
    assert_eq!(assets.get_bytes(&key("nope")).unwrap_err().kind, ErrorKind::NotFound);
    let names = |prefix: Option<&str>| {
        let prefix = prefix.map(key);
        assets.list(prefix.as_ref()).unwrap().iter().map(|e| e.key.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(names(None), ["art/a.txt", "art/bad.txt", "big.bin"]);
    assert_eq!(names(Some("art")), ["art/a.txt", "art/bad.txt"]);
    assert_eq!(names(Some("big.bin")), ["big.bin"]);
    assert!(names(Some("nope")).is_empty());

    assert_eq!(&*assets.fetch(&key("big.bin")).unwrap().wait().unwrap(), big);
    let mut stream = assets.stream(&key("big.bin")).unwrap();
    let mut got = Vec::new();
    let mut chunks = 0;
    while let Some(chunk) = stream.try_next().unwrap() {
        got.extend_from_slice(&chunk);
        chunks += 1;
    }
    assert!(chunks > 1);
    assert_eq!(got, big);
}

#[test]
fn trusted_path_functions() {
    let dir = TempDir::new();
    let file = dir.join("config.txt");
    write_atomic(&file, b"one").unwrap();
    write_atomic(&file, b"three").unwrap();
    assert_eq!(&*read(&file, 5).unwrap(), b"three");
    assert_eq!(read(&file, 4).unwrap_err().kind, ErrorKind::TooLarge);
    assert_eq!(read_dir(&dir).unwrap(), std::slice::from_ref(&file), "no temporary file is left");
    let meta = metadata(&file).unwrap();
    assert!(meta.is_file && !meta.is_dir && meta.len == 5 && meta.modified_ms.is_some());
    assert_eq!(write_atomic(&dir.join("no/such"), b"x").unwrap_err().kind, ErrorKind::NotFound);
    // A failed replace leaves the target and no temporary file.
    create_dir_all(&dir.join("folder/inside")).unwrap();
    assert!(write_atomic(&dir.join("folder"), b"x").is_err());
    assert_eq!(read_dir(&dir).unwrap(), [file.clone(), dir.join("folder")]);

    rename(&file, &dir.join("folder/inside/moved")).unwrap();
    remove_file(&dir.join("folder/inside/moved")).unwrap();
    remove_dir_all(&dir.join("folder")).unwrap();
    assert!(read_dir(&dir).unwrap().is_empty());
}

#[test]
fn mounting() {
    let dir = TempDir::new();
    std::fs::write(dir.join("a.txt"), "asset").unwrap();
    let mounts = mount("my-game", Some(&dir)).unwrap();
    assert_eq!(mounts.capabilities.backend, Backend::Native);
    assert_eq!(mounts.capabilities.persistence, Persistence::NativeDisk);
    assert_eq!(&*mounts.assets.get_str(&key("a.txt")).unwrap(), "asset");
    for bad in ["", "..", "a/b", "/abs"] {
        assert!(mount(bad, None).is_err(), "{bad:?}");
        assert!(data_dir(bad).is_err() && cache_dir(bad).is_err(), "{bad:?}");
    }
    assert!(data_dir("my-game").unwrap().ends_with("my-game"));
    assert_ne!(data_dir("my-game").unwrap(), cache_dir("my-game").unwrap());
}

#[cfg(unix)]
#[test]
fn apk_assets_store() {
    let dir = TempDir::new();
    let apk = dir.join("game.apk");
    let big: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
    let bytes = super::apk_zip::build_test_zip(
        &[
            ("AndroidManifest.xml", 8, b"", b"xml"),
            ("assets/", 0, b"", b""),
            ("assets/mods/x.efmod", 0, b"aligned", b"hello"),
            ("assets/big.bin", 0, b"pad", &big),
            ("assets/packed.dat", 8, b"", b"deflated"),
        ],
        b"apk comment",
    );
    std::fs::write(&apk, bytes).unwrap();

    let assets = ApkAssets::open(&apk).unwrap();
    assert_eq!(&*assets.get_str(&key("mods/x.efmod")).unwrap(), "hello");
    assert_eq!(assets.get_bytes(&key("missing")).unwrap_err().kind, ErrorKind::NotFound);
    let err = assets.get_bytes(&key("packed.dat")).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unsupported);
    assert!(err.message.contains("packed.dat"), "{err}");
    assert!(assets.stream(&key("packed.dat")).is_err());

    let names = |prefix: Option<&str>| {
        let prefix = prefix.map(key);
        assets.list(prefix.as_ref()).unwrap().into_iter().map(|e| e.key.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(names(None), ["big.bin", "mods/x.efmod", "packed.dat"]);
    assert_eq!(names(Some("mods")), ["mods/x.efmod"]);
    assert!(names(Some("mod")).is_empty());

    assert_eq!(&*assets.fetch(&key("big.bin")).unwrap().wait().unwrap(), big);
    let mut stream = assets.stream(&key("big.bin")).unwrap();
    let mut got = Vec::new();
    let mut chunks = 0;
    while let Some(chunk) = stream.try_next().unwrap() {
        got.extend_from_slice(&chunk);
        chunks += 1;
    }
    assert!(chunks > 1);
    assert_eq!(got, big);
}
