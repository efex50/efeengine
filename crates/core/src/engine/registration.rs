//! Component / host function / event registration and the API index export.

use super::*;

impl Engine {
    /// Register component type `T` (a `#[script_component]` or `#[derive(Component)]`
    /// type): script components are added to the type registry and the API index, tracked ones
    /// get change tracking. Inside [`Plugin::build`] the plugin is recorded as the owner,
    /// otherwise the owner is `engine`. Returns the component id (`None` for Rust-only
    /// components). Fails with `TypeError::Closed` once the game has started.
    pub fn register<T: types::ComponentInfo>(&mut self) -> Result<Option<u32>, TypeError> {
        T::register(self)
    }

    /// The owner recorded for types registered now: the plugin being built, else `engine`.
    #[doc(hidden)]
    pub fn current_owner(&self) -> String {
        self.schedule.current_owner().unwrap_or(types::ENGINE_OWNER).to_string()
    }

    #[doc(hidden)]
    pub fn check_registration_open(&self, what: &str) -> Result<(), TypeError> {
        self.check_api_open(|| format!("component `{what}`"))
    }

    /// Register component type `T` (owner `engine`); returns its id. This is the one way to
    /// make a component visible to scripts: it registers the type in the [`TypeRegistry`]
    /// (byte-level access for `engine.world.*`) and its layout in the API index.
    pub fn register_component<T: ScriptType + hecs::Component>(&mut self) -> Result<u32, TypeError> {
        self.register_component_owned::<T>(types::ENGINE_OWNER)
    }

    /// Like [`register_component`](Self::register_component) with an owner (the game's name or
    /// a mod name), recorded in the index.
    pub fn register_component_owned<T: ScriptType + hecs::Component>(&mut self, owner: &str) -> Result<u32, TypeError> {
        self.check_api_open(|| format!("component `{}`", std::any::type_name::<T>()))?;
        let id = self.state.types.register_owned::<T>(owner)?;
        self.index_or_rollback(id)
    }

    /// Register a layout-only struct (no component; e.g. from a mod); returns its id. It is
    /// also put in the API index, so functions can take `&Name` parameters.
    pub fn register_struct(&mut self, desc: efevm::StructDesc) -> Result<u32, TypeError> {
        self.check_api_open(|| format!("struct `{}`", desc.name))?;
        let id = self.state.types.register_struct(desc)?;
        self.index_or_rollback(id)
    }

    pub(super) fn check_api_open(&self, what: impl FnOnce() -> String) -> Result<(), TypeError> {
        if self.state.scripting.api_open() { Ok(()) } else { Err(TypeError::Closed { what: what() }) }
    }

    /// Whether API registration is still open: `register_host_fn`, `register_component(_owned)`,
    /// `register_struct`, `register_event` and `add_plugin` work from `Engine::new` until the game
    /// loop starts running (or the first frame runs when the engine is driven by `frame` /
    /// `run_frames` / `tick`). After that they return an error ("API registration is closed once
    /// the game loop starts; register in setup or Plugin::build; mods declare theirs in
    /// mod.toml"). Mods are exempt: what a mod declares registers at load, whenever that is.
    /// Not locked: systems, resources, Rust events, the renderer. Gate late features with
    /// `SystemEntry::enabled` / `run_if` instead (docs/SYSTEMS.md).
    pub fn api_open(&self) -> bool {
        self.state.scripting.api_open()
    }

    /// Open API registration again. Dev only (an editor or hot reload of game code); a shipped
    /// game never needs this. It does not re-run anything, and the next frame does not close it
    /// again once the first frame has run (until then the first frame still closes it).
    #[doc(hidden)]
    pub fn reopen_api(&mut self) -> &mut Self {
        self.state.scripting.set_api_open(true);
        self
    }

    /// Close API registration (what the game loop does when it starts).
    pub(crate) fn close_api(&mut self) {
        self.state.scripting.set_api_open(false);
    }

    /// Index the just-registered type `id`; if the index refuses it, remove it from the
    /// [`TypeRegistry`] again so both tables stay identical.
    pub(super) fn index_or_rollback(&mut self, id: u32) -> Result<u32, TypeError> {
        if let Err(e) = self.index_type(id) {
            self.state.types.unregister(id);
            return Err(e);
        }
        Ok(id)
    }

    /// Put the (just registered) type `id` in the scripting registry: the same `StructDesc`.
    pub(super) fn index_type(&mut self, id: u32) -> Result<(), TypeError> {
        let desc = self.state.types.get(id).map(|t| t.desc().clone()).ok_or(TypeError::Invalid("type vanished".into()))?;
        self.state.scripting.register_type(desc).map_err(|e| TypeError::Invalid(e.to_string()))
    }

    pub fn types(&self) -> &TypeRegistry {
        &self.state.types
    }

    // ---- API index (E4/E5) ----

    /// Everything scripts can call or see, as plain data: a snapshot of the host registry
    /// (engine functions, game functions, mod exports, component and struct layouts). The
    /// game name is the config title unless set with [`set_game_name`](Self::set_game_name).
    pub fn api_index(&self) -> efevm::ApiIndex {
        self.state.scripting.registry().index()
    }

    /// [`api_index`](Self::api_index) as the `.efapi` JSON text.
    pub fn export_api_index(&self) -> String {
        self.api_index().to_json()
    }

    /// Set the `game` name recorded in the index (default: the config title).
    pub fn set_game_name(&mut self, name: &str) {
        self.state.scripting.set_game(name);
    }

    /// Write [`export_api_index`](Self::export_api_index) to `path`.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_api_index(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        efeengine_platform::fs::native::write_atomic(path.as_ref(), self.export_api_index().as_bytes()).map_err(std::io::Error::other)
    }

    /// Write the component schema ([`export_schema`](Self::export_schema)) to `path`.
    #[cfg(not(target_family = "wasm"))]
    pub fn write_schema(&self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        efeengine_platform::fs::native::write_atomic(path.as_ref(), self.export_schema().as_bytes()).map_err(std::io::Error::other)
    }

    /// Make `game_loop` write the API index to `path` and return without running frames (what
    /// `EFE_API_EXPORT=<path>` does at creation). `None` turns it off.
    #[cfg(not(target_family = "wasm"))]
    pub fn set_api_export_path(&mut self, path: Option<std::path::PathBuf>) {
        self.api_export = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_index_registration_is_rolled_back() {
        use super::*;
        use crate::engine::config::EngineConfig;
        let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        // `Foo` is in the scripting index but not in the type registry, so indexing the new
        // `Foo` (a different layout) is refused and the registration must not stay behind.
        e.state.scripting.register_type(efevm::StructDesc::new("Foo", 4, 4)).unwrap();
        let before = e.types().len();
        assert!(e.register_struct(efevm::StructDesc::new("Foo", 8, 8)).is_err());
        assert!(e.types().by_name("Foo").is_none());
        assert!(e.types().get(TypeRegistry::id_of_name("Foo")).is_none());
        assert_eq!(e.types().len(), before);
        // the index still holds only the original layout
        assert_eq!(e.api_index().struct_type("Foo").map(|d| d.size), Some(4));
    }
}
