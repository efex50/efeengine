//! Shared helpers for the A5 system-side reload integration tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use efeengine_core::cache::{CacheConfig, CacheDir};
use efeengine_core::efemod::{Manifest, Package, Role, Side, SystemDecl, SystemKind};
use efeengine_core::efevm::ValType::{F32, I64};
use efeengine_core::efevm::{ApiType, FuncType, FunctionBuilder, HostFn, HostOk, Module, ModuleBuilder, Op};
use efeengine_core::mods::{Grant, LoadError, LoadInput, ModError, ModRequest};
use efeengine_core::prelude::*;
use efeengine_core::scripting::{LogLevel, ModuleId};

pub const DT: f64 = 1.0 / 60.0;

pub type Hits = Arc<Mutex<Vec<i64>>>;

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!("efe_a5_{tag}_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn replace_file(path: &Path, bytes: &[u8], bump_secs: u64) {
    std::fs::write(path, bytes).unwrap();
    let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000 + bump_secs);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
}

pub fn headless_engine(role: Option<Role>) -> (Engine, Hits) {
    let cfg =
        EngineConfig { fixed_dt: DT, script_cache: CacheConfig { disk: CacheDir::Off, ..Default::default() }, ..EngineConfig::headless() };
    let mut e = Engine::with_config(cfg).unwrap();
    e.define_namespace("test", 1, "testgame", "A5 reload test hooks.").unwrap();
    let hits: Hits = Arc::new(Mutex::new(Vec::new()));
    let h = hits.clone();
    e.register_host_fn(HostFn::new("test", "hit").doc("Record a numeric hit.").param("tag", ApiType::I64), move |_c, a, _r| {
        h.lock().unwrap().push(a.i64(0)?);
        Ok(HostOk::Continue)
    })
    .unwrap();
    if let Some(r) = role {
        e.insert_resource(r);
    }
    e.set_mod_policy(|r: &ModRequest<'_>| {
        Ok(Grant {
            namespaces: r.manifest.permissions.namespaces.clone(),
            budget: r.manifest.permissions.budget.unwrap_or(1_000_000),
            ..Grant::default()
        })
    });
    (e, hits)
}

pub fn count(hits: &Hits, tag: i64) -> usize {
    hits.lock().unwrap().iter().filter(|&&v| v == tag).count()
}

pub fn clear_hits(hits: &Hits) {
    hits.lock().unwrap().clear();
}

pub fn errors(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect()
}

pub fn warns(e: &Engine) -> Vec<String> {
    e.scripting().log_lines().filter(|l| l.level == LogLevel::Warn).map(|l| l.text.clone()).collect()
}

pub fn decl(export: &str, kind: SystemKind, side: Side) -> SystemDecl {
    SystemDecl { export: export.into(), kind, side }
}

pub fn make_manifest(id: &str, ver: &str, systems: Vec<SystemDecl>) -> Manifest {
    let mut m = Manifest::new(id, ver.parse().unwrap());
    m.permissions.namespaces = vec!["test".into()];
    m.systems = systems;
    m
}

pub fn pack(m: &Manifest, module: &Module) -> Vec<u8> {
    Package::write(m, &module.encode(), &BTreeMap::new()).unwrap()
}

pub fn load_pkg(e: &mut Engine, label: &str, bytes: &[u8]) -> Result<ModuleId, ModError> {
    match e.load_input(LoadInput::Package { label, bytes }) {
        Ok(l) => Ok(l.id()),
        Err(LoadError::Mod(err)) => Err(err),
        Err(LoadError::Script(err)) => Err(ModError::Script(err)),
        Err(other) => panic!("unexpected load error: {other}"),
    }
}

/// Exports `init` (tag 1), `srv_tick` (2), `cli_tick` (3), `hyb_tick` (4), and optional `ent`.
pub fn sided_module(include_ent: bool, ent_as_frame: bool) -> Module {
    let mut mb = ModuleBuilder::new();
    let hit = mb.import("test", "hit", FuncType::new([I64], []));

    let mut init = FunctionBuilder::new(2);
    init.const_i64(0, 1);
    init.call(hit, 0);
    init.ret(0);
    let init_fn = mb.add_func(FuncType::new([], []), init);
    mb.export_func("init", init_fn);

    for (name, tag) in [("srv_tick", 2), ("cli_tick", 3), ("hyb_tick", 4)] {
        let mut f = FunctionBuilder::new(2);
        f.const_i64(1, tag);
        f.call(hit, 1);
        f.ret(0);
        let id = mb.add_func(FuncType::new([F32], []), f);
        mb.export_func(name, id);
    }

    if include_ent {
        if ent_as_frame {
            let mut f = FunctionBuilder::new(2);
            f.const_i64(1, 11);
            f.call(hit, 1);
            f.ret(0);
            let id = mb.add_func(FuncType::new([F32], []), f);
            mb.export_func("ent", id);
        } else {
            let mut f = FunctionBuilder::new(5);
            f.const_i64(3, 10);
            f.call(hit, 3);
            f.const_i64(4, 1);
            f.op3(Op::I64Add, 3, 2, 4);
            f.ret(3);
            let id = mb.add_func(FuncType::new([I64, F32, I64], [I64]), f);
            mb.export_func("ent", id);
        }
    }

    mb.finish().unwrap()
}

pub fn default_decls() -> Vec<SystemDecl> {
    vec![
        decl("srv_tick", SystemKind::Frame, Side::Server),
        decl("cli_tick", SystemKind::Frame, Side::Client),
        decl("hyb_tick", SystemKind::Frame, Side::Hybrid),
        decl("ent", SystemKind::Entity, Side::Client),
    ]
}

pub fn swapped_decls() -> Vec<SystemDecl> {
    vec![
        decl("srv_tick", SystemKind::Frame, Side::Client),
        decl("cli_tick", SystemKind::Frame, Side::Server),
        decl("hyb_tick", SystemKind::Frame, Side::Hybrid),
        decl("ent", SystemKind::Entity, Side::Server),
    ]
}

#[cfg(feature = "efa")]
pub mod folder_sources {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use efa::asm::FileSource;
    use efeengine_core::mods::{ModBody, ModItem, ModSource};

    #[derive(Clone, Default)]
    pub struct MutableFolder(pub Arc<Mutex<BTreeMap<String, Vec<u8>>>>);

    impl MutableFolder {
        pub fn with(self, path: &str, text: &str) -> Self {
            self.0.lock().unwrap().insert(path.to_string(), text.as_bytes().to_vec());
            self
        }

        pub fn set(&self, path: &str, text: &str) {
            self.0.lock().unwrap().insert(path.to_string(), text.as_bytes().to_vec());
        }
    }

    impl FileSource for MutableFolder {
        fn read(&self, path: &str) -> Result<String, String> {
            let bytes = self.read_bytes(path)?;
            String::from_utf8(bytes).map_err(|e| e.to_string())
        }

        fn read_bytes(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.lock().unwrap().get(path).cloned().ok_or_else(|| format!("missing `{path}`"))
        }

        fn list(&self) -> Option<Vec<String>> {
            Some(self.0.lock().unwrap().keys().cloned().collect())
        }
    }

    #[derive(Clone, Default)]
    pub struct ControlledSource {
        folders: Arc<Mutex<BTreeMap<String, MutableFolder>>>,
        dirty: Arc<Mutex<Vec<String>>>,
    }

    impl ControlledSource {
        pub fn insert(&self, label: &str, folder: MutableFolder) {
            self.folders.lock().unwrap().insert(label.to_string(), folder);
        }

        pub fn mark_changed(&self, label: &str) {
            self.dirty.lock().unwrap().push(label.to_string());
        }
    }

    impl ModSource for ControlledSource {
        fn list(&mut self) -> Vec<ModItem> {
            self.folders
                .lock()
                .unwrap()
                .iter()
                .map(|(label, folder)| ModItem {
                    label: label.clone(),
                    body: ModBody::Folder { files: Box::new(folder.clone()), assets: Vec::new() },
                    user_provided: false,
                })
                .collect()
        }

        fn changed(&mut self) -> Vec<String> {
            std::mem::take(&mut *self.dirty.lock().unwrap())
        }
    }
}

#[cfg(feature = "efa")]
pub fn base_efa(val: i64) -> String {
    format!("fn ping() -> i64 {{\n    reg r\n    const.i64 r, {val}\n    ret r\n}}\nprovide ping() -> (r: i64) = ping, \"Ping.\"\n")
}

#[cfg(feature = "efa")]
pub fn base_toml(ver: &str) -> String {
    format!("[mod]\nid = \"base\"\nversion = \"{ver}\"\n")
}

#[cfg(feature = "efa")]
pub fn extra_toml(ver: &str) -> String {
    format!("[mod]\nid = \"extra\"\nversion = \"{ver}\"\n")
}
