//! [`NavigationPlugin`]: installs [`Navigation`] and schedules scene capture, fixed-tick
//! publication/search and optional `nav` scripting systems.

use efeengine_core::ecs::SceneUnloaded;
use efeengine_core::prelude::{Engine, Plugin, Stage, order};

use crate::config::NavConfig;
use crate::runtime::scheduler::Navigation;

/// Registered name of the `PreUpdate` frame-reset and scene-unload capture system (`order::INPUT + 25`).
pub const SCENE_SYSTEM: &str = "nav_scene_events";
/// Registered name of the `FixedUpdate` staged map publication system (`order::EARLY + 10`).
pub const PUBLISH_SYSTEM: &str = "nav_publish";
/// Registered name of the `FixedUpdate` deterministic search scheduler system (`order::EARLY + 30`).
pub const SEARCH_SYSTEM: &str = "nav_search";
/// Registered name of the `PreUpdate` script command pump system (`order::INPUT + 30`).
#[cfg(feature = "scripts")]
pub const SCRIPT_PUMP_SYSTEM: &str = "nav_script_pump";
/// Registered name of the `Update` script read-snapshot publish system (`order::SCRIPTS - 1`).
#[cfg(feature = "scripts")]
pub const SCRIPT_BEGIN_SYSTEM: &str = "nav_script_begin";
/// Registered name of the `Update` script read-snapshot release system (`order::SCRIPTS + 1`).
#[cfg(feature = "scripts")]
pub const SCRIPT_END_SYSTEM: &str = "nav_script_end";

/// Opt-in plugin installing deterministic navigation scheduling (and optional `nav` scripting).
#[derive(Clone, Copy, Debug)]
pub struct NavigationPlugin {
    /// Initial runtime configuration (capacities, budgets and retention policy).
    pub config: NavConfig,
    /// Whether to register the `nav` Büke scripting namespace (requires feature `scripts`).
    #[cfg(feature = "scripts")]
    pub scripts: bool,
}

impl Default for NavigationPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl NavigationPlugin {
    /// Create a plugin with default [`NavConfig`] and scripting disabled until opted in.
    pub fn new() -> Self {
        Self {
            config: NavConfig::default(),
            #[cfg(feature = "scripts")]
            scripts: false,
        }
    }

    /// Create a plugin using a custom [`NavConfig`].
    pub fn with_config(config: NavConfig) -> Self {
        Self {
            config,
            #[cfg(feature = "scripts")]
            scripts: false,
        }
    }

    /// Enable the `nav` Büke scripting namespace and script pump/snapshot systems.
    #[cfg(feature = "scripts")]
    pub fn with_scripts(mut self) -> Self {
        self.scripts = true;
        self
    }
}

impl Plugin for NavigationPlugin {
    fn name(&self) -> &str {
        "efeengine-navigation"
    }

    fn build(&self, engine: &mut Engine) {
        engine.insert_resource(Navigation::new(self.config));

        #[cfg(feature = "scripts")]
        let script_bridge = if self.scripts { crate::scripting::register(engine) } else { None };

        // Captures SceneUnloaded even on 0-step frames and resets per-frame telemetry.
        engine
            .add_system(Stage::PreUpdate, |cx| {
                let mut unloads: Vec<(u64, u32)> = Vec::new();
                let mut max_seq = 0u64;
                if let Some(nav) = cx.resources.get::<Navigation>()
                    && nav.has_scene_maps()
                {
                    let last_seq = nav.last_scene_seq();
                    for ev in cx.events::<SceneUnloaded>() {
                        if ev.seq > last_seq {
                            unloads.push((ev.seq, ev.id));
                            max_seq = max_seq.max(ev.seq);
                        }
                    }
                }
                if let Some(nav) = cx.resources.get_mut::<Navigation>() {
                    nav.begin_frame();
                    if !unloads.is_empty() {
                        unloads.sort_by_key(|&(seq, _)| seq);
                        for (_, scene_id) in unloads {
                            nav.queue_scene_unload(scene_id);
                        }
                        nav.advance_scene_seq(max_seq);
                    }
                }
            })
            .order(order::INPUT + 25)
            .name(SCENE_SYSTEM);

        engine
            .add_system(Stage::FixedUpdate, |cx| {
                if let Some(nav) = cx.resources.get_mut::<Navigation>() {
                    nav.publish_pending();
                }
            })
            .order(order::EARLY + 10)
            .name(PUBLISH_SYSTEM);

        engine
            .add_system(Stage::FixedUpdate, |cx| {
                if let Some(nav) = cx.resources.get_mut::<Navigation>() {
                    nav.advance_tick();
                }
            })
            .order(order::EARLY + 30)
            .name(SEARCH_SYSTEM);

        #[cfg(feature = "scripts")]
        if let Some(scripts) = script_bridge {
            let s = scripts.clone();
            engine.add_system(Stage::PreUpdate, move |cx| crate::scripting::pump(&s, cx)).order(order::INPUT + 30).name(SCRIPT_PUMP_SYSTEM);

            let s = scripts.clone();
            engine
                .add_system(Stage::Update, move |cx| crate::scripting::begin_script_stage(&s, cx))
                .order(order::SCRIPTS - 1)
                .name(SCRIPT_BEGIN_SYSTEM);

            let s = scripts;
            engine
                .add_system(Stage::Update, move |cx| crate::scripting::end_script_stage(&s, cx))
                .order(order::SCRIPTS + 1)
                .name(SCRIPT_END_SYSTEM);
        }
    }
}
