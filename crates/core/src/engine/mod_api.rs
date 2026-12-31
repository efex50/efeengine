//! Loading, reloading and unloading scripts and mods.

use super::*;

impl Engine {
    // ---- scripting (E5) ----

    /// The scripting runtime: the host registry (the API index) and the loaded modules.
    pub fn scripting(&self) -> &Scripting {
        &self.state.scripting
    }

    pub fn scripting_mut(&mut self) -> &mut Scripting {
        &mut self.state.scripting
    }

    /// Define a namespace for the game's own host functions (`owner`: usually the game's name;
    /// `engine` is reserved).
    pub fn define_namespace(&mut self, name: &str, version: u32, owner: &str, doc: &str) -> Result<(), efevm::RegistryError> {
        self.state.scripting.define_namespace(name, version, owner, doc)
    }

    /// Register a host function in the one registry: it becomes callable by modules loaded
    /// afterwards and appears in the API index; its owner is its namespace's owner. The
    /// closure gets the [`ScriptHost`](scripting::ScriptHost) (world, commands, time, input, ...).
    pub fn register_host_fn<F>(&mut self, desc: efevm::HostFn, f: F) -> Result<(), efevm::RegistryError>
    where
        F: Fn(
                &mut efevm::Caller<'_, scripting::ScriptHost>,
                &efevm::Args<'_>,
                &mut efevm::Results<'_>,
            ) -> Result<efevm::HostOk, efevm::Trap>
            + Send
            + Sync
            + 'static,
    {
        self.state.scripting.register_host_fn(desc, f)
    }

    /// Register a script event of the game: its namespace must be defined with
    /// [`define_namespace`](Self::define_namespace) (owner = that namespace's owner), its name an
    /// identifier, its doc not blank, its payload (if any) a registered struct (see
    /// [`register_struct`](Self::register_struct)). It is what makes the event usable by scripts
    /// (modules list it in their events section and call `engine.events.*`) and what puts it in
    /// the API index. The engine itself registers no events today (`engine.*` namespaces are
    /// reserved for it).
    pub fn register_event(&mut self, desc: efevm::EventDesc) -> Result<(), efevm::RegistryError> {
        self.state.scripting.register_event(desc)?;
        self.flush_script_logs();
        Ok(())
    }

    /// Send the registered script event `event` (`namespace.name`) with `payload` bytes from
    /// outside a system; readable by scripts and systems during the next frame. Refused if the
    /// event is not registered or the payload is not exactly its struct's size.
    pub fn send_script_event(&mut self, event: &str, payload: &[u8]) -> Result<(), scripting::ScriptEventError> {
        self.state.scripting.check_event(event, payload.len())?;
        self.events.send(ScriptEvent { event: event.to_string(), payload: payload.to_vec() });
        Ok(())
    }

    /// Load a game script module (all namespaces may be imported); runs its `init` at once.
    pub fn load_module(&mut self, name: &str, bytes: &[u8]) -> Result<ModuleId, ScriptError> {
        let id = self.state.scripting.load_module(name, bytes)?;
        self.run_script_inits();
        Ok(id)
    }

    /// Load a mod (only `opts.allowed` namespaces may be imported). What its module declares
    /// as provides (section 13) is registered, and so in the index, when this returns (before
    /// its `init` runs, which happens at once). See [`Scripting::load_mod`].
    pub fn load_mod(&mut self, bytes: &[u8], opts: ModOptions) -> Result<ModuleId, ScriptError> {
        let id = self.state.scripting.load_mod(bytes, opts)?;
        self.run_script_inits();
        Ok(id)
    }

    /// Unload a module: its instance is dropped and its namespace, functions and types leave
    /// the index. Refused with [`ScriptError::Needed`] while another loaded module imports
    /// from its namespaces or copies its structs; see
    /// [`unload_module_and_dependents`](Self::unload_module_and_dependents).
    pub fn unload_module(&mut self, id: ModuleId) -> Result<(), ScriptError> {
        let name = self.state.scripting.unload(id)?;
        let EngineState { scripting, resources, types, world, .. } = &mut self.state;
        scripting.release_module(id, resources);
        scripting.release_module_state(id, &name, world, types, false);
        Ok(())
    }

    /// Unload `id` and every loaded module that depends on it, transitively, dependents first
    /// (the latest loaded first). Returns the unloaded modules in that order, `id` last.
    pub fn unload_module_and_dependents(&mut self, id: ModuleId) -> Result<Vec<ModuleId>, ScriptError> {
        let removed = self.state.scripting.unload_cascade(id)?;
        let EngineState { scripting, resources, types, world, .. } = &mut self.state;
        for (id, name) in &removed {
            scripting.release_module(*id, resources);
            scripting.release_module_state(*id, name, world, types, false);
        }
        Ok(removed.into_iter().map(|(id, _)| id).collect())
    }

    // ---- mod packages (E8) ----

    /// Set the game's policy for mod packages: what each package is granted. Until set, the
    /// [`DefaultPolicy`](scripting::DefaultPolicy) grants no namespace.
    pub fn set_mod_policy(&mut self, policy: impl ModPolicy + 'static) {
        self.state.scripting.set_mod_policy(policy);
    }

    /// Install an asset handler: it takes over the assets of packages and mod folders that it
    /// `matches` (see [`AssetHandler`]). The first matching handler owns an asset.
    pub fn add_asset_handler(&mut self, h: impl AssetHandler + 'static) {
        self.state.scripting.add_asset_handler(h);
    }

    /// Register a source of mods for [`load_mods`](Self::load_mods) and hot reload.
    pub fn add_mod_source(&mut self, s: impl ModSource + 'static) {
        self.state.scripting.add_mod_source(s);
    }

    /// The engine's compile and decode cache.
    pub fn cache(&mut self) -> &mut ScriptCache {
        &mut self.state.scripting.cache
    }

    /// Load one input (see [`LoadInput`]); runs `init` at once. `Efa` and `Efvm` are game
    /// code (no policy); `Package` and `Folder` go through the mod pipeline (game check, id
    /// clash, dependencies, policy, asset check, link, asset commit). See `scripting/packages.rs`.
    pub fn load_input(&mut self, input: LoadInput<'_>) -> Result<Loaded, LoadError> {
        self.load_input_at(input, None)
    }

    fn load_input_at(&mut self, input: LoadInput<'_>, package_dir: Option<&std::path::Path>) -> Result<Loaded, LoadError> {
        let dir_buf = scripting::normalize_package_dir_pub(package_dir);
        let loaded = match input {
            #[cfg(feature = "efa")]
            LoadInput::Efa { name, files, root } => {
                let scripting = &mut self.state.scripting;
                let index = scripting.registry().index();
                let game = scripting.registry().game().to_string();
                let (module, _) =
                    scripting.cache.compile(&game, root, files, &index, &efa::asm::AsmOptions::default()).map_err(LoadError::Compile)?;
                Loaded::Module(scripting.load_module_decoded(name, module)?)
            }
            #[cfg(all(feature = "buke", feature = "efa"))]
            LoadInput::Buke { name, files, root } => {
                let src = files.read(root).map_err(LoadError::Io)?;
                let scripting = &mut self.state.scripting;
                let compiled = scripting.compile_buke_game(name, &src).map_err(LoadError::Buke)?;
                Loaded::Module(scripting.install_buke_game(name, &compiled)?)
            }
            LoadInput::Efvm { name, bytes } => Loaded::Module(self.state.scripting.load_module(name, bytes)?),
            LoadInput::Package { label, bytes } => {
                let b = self.state.scripting.read_built_at(label, bytes, dir_buf)?;
                let EngineState { scripting, resources, types, world, .. } = &mut self.state;
                Loaded::Package(scripting.load_package_item(b, resources, world, types)?)
            }
            #[cfg(feature = "efa")]
            LoadInput::Folder { label, files, assets } => {
                let mut b = self.state.scripting.build_folder(label, files, assets, None)?;
                b.package_dir = dir_buf;
                let EngineState { scripting, resources, types, world, .. } = &mut self.state;
                Loaded::Package(scripting.load_package_item(b, resources, world, types)?)
            }
        };
        self.run_script_inits();
        Ok(loaded)
    }

    /// Load a file or folder: a mod folder (has `mod.toml`), `.efa`, `.efvm` (game modules named
    /// after the file stem) or `.efmod`. A mod whose id is already loaded fails with
    /// [`ModError::AlreadyLoaded`]; see [`reload_mod`](Self::reload_mod).
    #[cfg(not(target_family = "wasm"))]
    pub fn load(&mut self, path: impl AsRef<std::path::Path>) -> Result<Loaded, LoadError> {
        self.with_path_input(path.as_ref(), Self::load_input_at)
    }

    /// Reload the mod at `path` (an `.efmod` file or a mod folder): see
    /// [`reload_mod_input`](Self::reload_mod_input).
    #[cfg(not(target_family = "wasm"))]
    pub fn reload_mod(&mut self, path: impl AsRef<std::path::Path>) -> Result<Reloaded, LoadError> {
        self.with_path_input(path.as_ref(), Self::reload_mod_input_at)
    }

    /// Read `path` into the [`LoadInput`] its kind calls for and hand it to `f`.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn with_path_input<T>(
        &mut self,
        path: &std::path::Path,
        f: impl for<'a> FnOnce(&mut Engine, LoadInput<'a>, Option<&std::path::Path>) -> Result<T, LoadError>,
    ) -> Result<T, LoadError> {
        let display = path.display().to_string();
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        use efeengine_platform::fs::native;
        let is_file = |p: &std::path::Path| native::metadata(p).is_ok_and(|m| m.is_file);
        let read =
            |p: &std::path::Path| native::read(p, efemod::ReadLimits::HARD.file_size).map_err(|e| LoadError::Io(format!("{display}: {e}")));
        if native::metadata(path).is_ok_and(|m| m.is_dir) {
            if !is_file(&path.join("mod.toml")) {
                return Err(LoadError::UnknownKind(display));
            }
            #[cfg(feature = "efa")]
            {
                let assets = efa::mod_folder::list_assets(path).map_err(LoadError::Io)?;
                let files = efa::asm::FsSource::with_prefix(path, display);
                return f(self, LoadInput::Folder { label: &file_name, files: &files, assets: &assets }, Some(path));
            }
            #[cfg(not(feature = "efa"))]
            return Err(LoadError::CompilerDisabled);
        }
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "efa" => {
                #[cfg(feature = "efa")]
                {
                    let (files, root) = efa::asm::FsSource::for_file(&display);
                    if !is_file(path) {
                        return Err(LoadError::Io(format!("{display}: not a file")));
                    }
                    f(self, LoadInput::Efa { name: &stem, files: &files, root: &root }, None)
                }
                #[cfg(not(feature = "efa"))]
                Err(LoadError::CompilerDisabled)
            }
            #[cfg(all(feature = "buke", feature = "efa"))]
            "buke" => {
                let (files, root) = efa::asm::FsSource::for_file(&display);
                if !is_file(path) {
                    return Err(LoadError::Io(format!("{display}: not a file")));
                }
                f(self, LoadInput::Buke { name: &stem, files: &files, root: &root }, None)
            }
            "efvm" => {
                let bytes = read(path)?;
                f(self, LoadInput::Efvm { name: &stem, bytes: &bytes }, None)
            }
            "efmod" => {
                let bytes = read(path)?;
                f(self, LoadInput::Package { label: &file_name, bytes: &bytes }, path.parent())
            }
            _ => Err(LoadError::UnknownKind(display)),
        }
    }

    /// Replace a loaded mod by a new version of it (`Package` or `Folder`; a game module is
    /// [`LoadError::NotAMod`]). The loaded mod is the one with the same manifest id:
    ///
    /// - none loaded: it is loaded like [`load_input`](Self::load_input) ([`Reloaded::Loaded`]);
    /// - same content hash: nothing happens ([`Reloaded::Unchanged`]);
    /// - otherwise the mod and its loaded dependents are unloaded (asset handlers get
    ///   `unload`), the new version loads, and the dependents load again against it (folder
    ///   dependents are recompiled). If any step fails, everything is unloaded again and the
    ///   previous versions are loaded back; the error is [`ModError::ReloadFailed`] with
    ///   `restored` telling whether that worked. A game module that depends on the mod makes
    ///   the reload fail up front, nothing changed.
    ///
    /// Module ids change (an id is never reused) and `init` runs again for every module that
    /// was loaded again.
    pub fn reload_mod_input(&mut self, input: LoadInput<'_>) -> Result<Reloaded, LoadError> {
        self.reload_mod_input_at(input, None)
    }

    fn reload_mod_input_at(&mut self, input: LoadInput<'_>, package_dir: Option<&std::path::Path>) -> Result<Reloaded, LoadError> {
        let dir_buf = scripting::normalize_package_dir_pub(package_dir);
        let EngineState { scripting, resources, types, world, .. } = &mut self.state;
        let reloaded = match input {
            #[cfg(feature = "efa")]
            LoadInput::Efa { name, .. } => return Err(LoadError::NotAMod(name.to_string())),
            #[cfg(all(feature = "buke", feature = "efa"))]
            LoadInput::Buke { name, .. } => return Err(LoadError::NotAMod(name.to_string())),
            LoadInput::Efvm { name, .. } => return Err(LoadError::NotAMod(name.to_string())),
            LoadInput::Package { label, bytes } => {
                let b = scripting.read_built_at(label, bytes, dir_buf)?;
                let (manifest, hash) = (b.pkg.manifest.clone(), b.hash.clone());
                if let Some(idx) = scripting.loaded_mod_idx(&manifest.id)
                    && (scripting.modules[idx].package.as_ref().is_some_and(|p| p.hash != hash)
                        || scripting.native_selection_differs(idx, &manifest))
                {
                    scripting.preflight_consent_and_native(&b, None, false)?;
                }
                scripting.reload_one(&manifest, &hash, label, Box::new(move |_| Ok((b, None))), resources, types, world)
            }
            #[cfg(feature = "efa")]
            LoadInput::Folder { label, files, assets } => {
                let (manifest, hash) = Scripting::peek_folder(files)?;
                let (l, h) = (label.to_string(), hash.clone());
                let build = Box::new(move |s: &mut Scripting| {
                    s.build_folder(&l, files, assets, Some(h)).map(|mut b| {
                        b.package_dir = dir_buf;
                        (b, None)
                    })
                });
                scripting.reload_one(&manifest, &hash, label, build, resources, types, world)
            }
        };
        // Also after a failure: a restored version runs its `init` again.
        self.run_script_inits();
        Ok(reloaded?)
    }

    /// Load the mods of every registered source ([`add_mod_source`](Self::add_mod_source)):
    /// every source is listed, the manifests are read, the dependencies are resolved over all
    /// items and the loaded packages, items load in dependency order (ties by id) and the
    /// dependents of an item that fails are skipped (`ResolveProblem::DependencyFailed`).
    /// `init`s run after all loads. With no source the report is empty.
    ///
    /// A mod whose id is already loaded with the same contents is listed in `skipped`; with
    /// other contents it fails with [`ModError::AlreadyLoaded`] (use
    /// [`reload_mods`](Self::reload_mods)).
    pub fn load_mods(&mut self) -> LoadReport {
        let EngineState { scripting, resources, types, world, .. } = &mut self.state;
        let report = scripting.load_mods(resources, types, world, false);
        self.run_script_inits();
        report
    }

    /// Bring the loaded mods in line with the registered sources, with one dependency
    /// resolve: new mods load, mods whose content hash changed are replaced (the rules of
    /// [`reload_mod_input`](Self::reload_mod_input), all changed mods swapped together so
    /// that mods can change in step), unchanged mods are `skipped`, and mods that came from a
    /// source that no longer lists them are unloaded (`unloaded`, dependents included).
    pub fn reload_mods(&mut self) -> LoadReport {
        let EngineState { scripting, resources, types, world, .. } = &mut self.state;
        let report = scripting.load_mods(resources, types, world, true);
        self.run_script_inits();
        report
    }

    /// Unload every mod (packages and folders, however they were loaded), dependents before
    /// their dependencies, calling the asset handlers' `unload`. Game modules stay loaded; a
    /// mod that a game module still depends on stays too and is listed in `failed`.
    pub fn unload_mods(&mut self) -> UnloadReport {
        let EngineState { scripting, resources, types, world, .. } = &mut self.state;
        scripting.unload_mods(resources, types, world)
    }

    /// Hot reload the package `id` from `path` (see `Scripting::watch_package`).
    #[cfg(not(target_family = "wasm"))]
    pub fn watch_package(&mut self, id: ModuleId, path: impl AsRef<std::path::Path>) -> Result<(), ScriptError> {
        self.state.scripting.watch_package(id, path)
    }

    /// The manifest, grant and assets of the package behind `id`.
    pub fn package(&self, id: ModuleId) -> Option<&PackageInfo> {
        self.state.scripting.package(id)
    }

    /// An asset of the package behind `id` (path without `assets/`).
    pub fn package_asset(&self, id: ModuleId, path: &str) -> Option<&[u8]> {
        self.state.scripting.package_asset(id, path)
    }

    /// Hot reload the game script `id` from its `.efa` (or `.buke`) source `path` (see [`Scripting::watch_source`]).
    #[cfg(all(not(target_family = "wasm"), any(feature = "efa", feature = "buke")))]
    pub fn watch_source(&mut self, id: ModuleId, path: impl AsRef<std::path::Path>) -> Result<(), ScriptError> {
        self.state.scripting.watch_source(id, path)
    }

    /// Hot reload `id` from `path` (see [`Scripting::watch`]).
    #[cfg(not(target_family = "wasm"))]
    pub fn watch_module(&mut self, id: ModuleId, path: impl AsRef<std::path::Path>) -> Result<(), ScriptError> {
        self.state.scripting.watch(id, path)
    }

    /// What the most recent run of scripts did (write conflicts, spawn overflows, lanes, dropped events).
    pub fn script_stats(&self) -> scripting::ScriptStats {
        self.state.scripting.stats()
    }

    /// Run the pending `init`s outside a frame (with the engine's world) and apply what they queued.
    pub(super) fn run_script_inits(&mut self) {
        let events: Vec<ScriptEvent> = self.events.get_or_empty::<ScriptEvent>().iter().cloned().collect();
        let events_to: Vec<(u32, ScriptEvent)> =
            self.events.get_or_empty::<scripting::TargetedScriptEvent>().iter().map(|t| (t.module.0, t.event.clone())).collect();
        {
            let Engine { state, commands, exec, .. } = self;
            let EngineState { world, types, input, time, scripting, .. } = state;
            scripting.enter(world, types, time, input, events, events_to);
            scripting.run_inits(exec);
            scripting.leave(world, commands);
        }
        for ev in self.state.scripting.take_events() {
            self.events.send(ev);
        }
        self.apply_commands();
        self.flush_script_logs();
    }

    /// One line per outcome of a `load_mods` / `reload_mods` through the engine logger.
    pub(super) fn log_load_report(&mut self, r: &LoadReport) {
        self.logger.info(&format!(
            "mods: {} loaded, {} reloaded, {} unchanged, {} unloaded, {} failed",
            r.loaded.len(),
            r.reloaded.len(),
            r.skipped.len(),
            r.unloaded.len(),
            r.failed.len()
        ));
        for (label, _) in &r.reloaded {
            self.logger.info(&format!("mods: reloaded {label}"));
        }
        for (label, _) in &r.loaded {
            self.logger.info(&format!("mods: loaded {label}"));
        }
        for id in &r.unloaded {
            self.logger.info(&format!("mods: unloaded {id}"));
        }
        for (label, e) in &r.failed {
            self.logger.error(&format!("mods: {label}: {e}"));
        }
    }

    /// Send the log lines scripts produced through the engine logger.
    pub(super) fn flush_script_logs(&mut self) {
        for l in self.state.scripting.drain_logs() {
            match l.level {
                scripting::LogLevel::Info => self.logger.info(&l.text),
                scripting::LogLevel::Warn => self.logger.warn(&l.text),
                scripting::LogLevel::Error => self.logger.error(&l.text),
            }
        }
    }
}
