//! Which native code, if any, an instance runs: AOT code the game registered for exactly these
//! module bytes, else the JIT, else none (the interpreter). Neither is used for a mod without
//! the `jit` grant, so never for a user-provided one.

use efevm::Instance;

use super::Scripting;
use super::host::ScriptHost;
#[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
use super::types::LogLevel;
use super::types::ModuleId;
use crate::engine::config::ScriptBackend;

impl Scripting {
    /// Register code compiled ahead of time by `efevm-aot` in the game's build script: the
    /// table it generates, `include!`d and passed here. A module (game code or a shipped mod
    /// with the `jit` grant) whose bytes match an artifact runs it instead of being compiled;
    /// this applies to the modules loaded now and to every instance made later. Only call it
    /// with tables linked into the game: there is deliberately no way to read one from a file
    /// or a package. [`ScriptBackend::Interpreter`] ignores them.
    #[cfg(all(feature = "aot", not(target_arch = "wasm32")))]
    pub fn register_aot(&mut self, artifacts: &'static [efevm_jit::AotModule]) {
        self.aot.extend(artifacts);
        self.reattach();
    }

    /// Whether module `id`'s instance currently runs registered ahead-of-time code (then
    /// [`runs_on_jit`](Self::runs_on_jit), which means "runs natively", is true too).
    pub fn runs_on_aot(&self, id: ModuleId) -> bool {
        self.modules.get(id.0 as usize).is_some_and(|m| m.aot && m.instance.as_ref().is_some_and(|i| i.has_backend()))
    }

    /// Gives every loaded instance the backend it should have now.
    pub(crate) fn reattach(&mut self) {
        for i in 0..self.modules.len() {
            let Some(mut inst) = self.modules[i].instance.take() else { continue };
            inst.set_backend(None);
            let (name, may) = (self.modules[i].name.clone(), self.modules[i].jit);
            self.modules[i].aot = self.attach_backend(&mut inst, &name, may);
            self.modules[i].instance = Some(inst);
        }
    }

    /// Install (or leave out) native code on a fresh instance, following [`ScriptBackend`].
    /// `may_jit` is false for a mod without a grant. Never fails: a module that cannot run
    /// natively keeps the interpreter. Returns true when the installed code is AOT code.
    #[cfg(all(feature = "jit", not(target_arch = "wasm32")))]
    pub(crate) fn attach_backend(&mut self, inst: &mut Instance<ScriptHost>, name: &str, may_jit: bool) -> bool {
        if self.backend == ScriptBackend::Interpreter || !may_jit {
            return false;
        }
        let opts = efevm_jit::JitOptions {
            opt_level: if self.jit_cfg.optimize { efevm_jit::OptLevel::Speed } else { efevm_jit::OptLevel::None },
            max_native_stack: self.jit_cfg.max_native_stack,
            ..efevm_jit::JitOptions::default()
        };
        #[cfg(feature = "aot")]
        if self.attach_aot(inst, name, &opts) {
            return true;
        }
        let refused = match self.jit_cache.enable(inst, &opts) {
            Ok(code) => {
                // Partly compiled: the listed functions run in the interpreter, the rest natively.
                if let Some(first) = code.interpreted().first() {
                    let text = format!(
                        "[{name}] the JIT left {} function(s) to the interpreter, the rest runs natively; first reason: {first}",
                        code.interpreted().len()
                    );
                    if self.warned.insert(format!("jit-partial-{name}")) {
                        self.log(LogLevel::Info, text);
                    }
                }
                return false;
            }
            Err(refused) => refused,
        };
        let function = refused.function.map(|f| format!(" (function `{f}`)")).unwrap_or_default();
        let text = format!("[{name}] the JIT could not compile the module, running it in the interpreter{function}: {}", refused.error);
        if refused.error.func().is_none() {
            self.warn_once(format!("jit-host-{name}"), text);
        } else if refused.first {
            self.log(LogLevel::Warn, text);
        }
        false
    }

    #[cfg(not(all(feature = "jit", not(target_arch = "wasm32"))))]
    pub(crate) fn attach_backend(&mut self, _inst: &mut Instance<ScriptHost>, _name: &str, may_jit: bool) -> bool {
        if self.backend == ScriptBackend::Jit && may_jit {
            self.warn_once(
                "jit-unavailable".to_string(),
                "ScriptBackend::Jit was requested but the JIT is not compiled in (feature `jit`, native only): scripts run in the interpreter".to_string(),
            );
        }
        false
    }

    /// An artifact with the module's digest is used if it was built for this runtime. When one
    /// is refused, or only an artifact of the module's name with other bytes exists (stale
    /// build, hot reload), that is logged once.
    #[cfg(all(feature = "aot", not(target_arch = "wasm32")))]
    fn attach_aot(&mut self, inst: &mut Instance<ScriptHost>, name: &str, opts: &efevm_jit::JitOptions) -> bool {
        if self.aot.is_empty() {
            return false;
        }
        let digest = efevm_jit::module_digest(inst.module());
        let refused = match self.aot.iter().find(|a| *a.digest() == digest) {
            Some(artifact) => match efevm_jit::enable_aot(inst, artifact, opts) {
                Ok(()) => return true,
                Err(e) => e,
            },
            None if self.aot.iter().any(|a| a.name() == name) => efevm_jit::AotMismatch::Bytes,
            None => return false,
        };
        self.warn_once(format!("aot-{name}-{refused}"), format!("[{name}] not using its ahead-of-time code: {refused}"));
        false
    }
}
