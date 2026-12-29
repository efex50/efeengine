//! Systems, plugins and parallelism.

use super::*;

impl Engine {
    /// Add a system to `stage`. Systems of a stage run sorted by `(order, registration index)`;
    /// the default order is [`order::USER`]. Chain `.order(n)` / `.name(..)` on the result.
    pub fn add_system(&mut self, stage: Stage, f: impl FnMut(&mut Ctx<'_>) + 'static) -> SystemEntry<'_> {
        let name = std::any::type_name_of_val(&f);
        self.schedule.add(stage, Box::new(f), name)
    }

    /// Add a parallel system to `stage`. `access` declares the components and resources it
    /// reads and writes; systems whose accesses do not conflict run at the same time (see
    /// `docs/THREADING.md`). The result is the same for every thread count.
    pub fn add_par_system(&mut self, stage: Stage, access: Access, f: impl FnMut(&ParCtx<'_>) + Send + 'static) -> SystemEntry<'_> {
        let name = std::any::type_name_of_val(&f);
        self.schedule.add_par_default(stage, access, Box::new(f), name)
    }

    /// Add a plugin: checks that its name is new and its dependencies are added, then runs
    /// [`Plugin::build`]. Systems added during `build` are tagged with the plugin's name.
    /// Plugins may add plugins from `build` (their dependencies must come first).
    pub fn add_plugin(&mut self, p: impl Plugin) -> Result<&mut Self, PluginError> {
        let name = p.name().to_string();
        if !self.api_open() {
            return Err(PluginError::Closed(name));
        }
        if self.has_plugin(&name) {
            return Err(PluginError::AlreadyAdded(name));
        }
        if let Some(missing) = p.dependencies().iter().find(|d| !self.has_plugin(d)) {
            return Err(PluginError::MissingDependency { plugin: name, missing: (*missing).to_string() });
        }
        self.plugins.push(name.clone());
        let prev = self.schedule.swap_owner(Some(name.as_str().into()));
        p.build(self);
        self.schedule.swap_owner(prev);
        Ok(self)
    }

    /// Whether a plugin named `name` was added.
    pub fn has_plugin(&self, name: &str) -> bool {
        self.plugins.iter().any(|p| p == name)
    }

    /// Names of the added plugins, in add order.
    pub fn plugins(&self) -> &[String] {
        &self.plugins
    }

    /// Enable or disable every system named `name` (the name set with `.name(..)`, else the
    /// type name of its closure; if several systems share a name, all are changed). A disabled
    /// system is skipped, does not split batches and does not advance its change tick, so when
    /// re-enabled it sees every change since it last ran. Errors if no system has that name.
    pub fn set_system_enabled(&mut self, name: &str, enabled: bool) -> Result<(), ScheduleError> {
        if self.schedule.set_enabled(name, enabled) == 0 {
            return Err(ScheduleError::UnknownSystem(name.to_string()));
        }
        Ok(())
    }

    /// Whether the system `name` is enabled (with several of that name: whether any is);
    /// `None` if there is no such system. A system whose `run_if` is false still counts as enabled.
    pub fn is_system_enabled(&self, name: &str) -> Option<bool> {
        self.schedule.is_enabled(name)
    }

    /// Remove every system named `name` from all stages and return how many were removed
    /// (an error if none). Systems can be removed at any time from outside the schedule; from
    /// inside a system use `ctx.schedule().remove(..)`.
    pub fn remove_system(&mut self, name: &str) -> Result<usize, ScheduleError> {
        match self.schedule.remove(name) {
            0 => Err(ScheduleError::UnknownSystem(name.to_string())),
            n => Ok(n),
        }
    }

    /// `(name, enabled)` of each system of `stage` in execution order.
    pub fn system_states(&self, stage: Stage) -> Vec<(&str, bool)> {
        self.schedule.system_states(stage)
    }

    /// System names of `stage` in execution order (disabled systems included).
    pub fn system_names(&self, stage: Stage) -> Vec<&str> {
        self.schedule.system_names(stage)
    }

    /// Owning plugin of each system of `stage` (`None` = added outside any plugin), in execution order.
    pub fn system_owners(&self, stage: Stage) -> Vec<Option<&str>> {
        self.schedule.system_owners(stage)
    }

    /// Number of batches of `stage` (systems in one batch run at the same time).
    #[doc(hidden)]
    pub fn batch_count(&mut self, stage: Stage) -> usize {
        self.schedule.batch_count(stage)
    }

    /// The current parallelism: the number of threads (the caller plus pool workers) that run
    /// a parallel batch.
    pub fn threads(&self) -> usize {
        self.exec.threads()
    }

    /// Change the parallelism at runtime. The global pool grows if needed (never shrinks).
    pub fn set_threads(&mut self, threads: Threads) {
        self.config.threads = threads;
        self.exec = Executor::new(resolve_threads(threads, self.config.headless));
    }
}
