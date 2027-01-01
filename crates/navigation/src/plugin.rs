//! [`NavigationPlugin`]: installs [`Navigation`] and schedules scene capture, fixed-tick
//! publication/search and optional `nav` scripting systems.

use efeengine_core::ecs::SceneUnloaded;
use efeengine_core::prelude::{Engine, Plugin, Stage, order};

use crate::bake::job_types::BakeSchedulerConfig;
use crate::bake::jobs::NavBuilds;
use crate::carve::{CARVE_SYSTEM, CarveConfig, NavCarving, run_carve_tick};
use crate::config::NavConfig;
use crate::runtime::scheduler::Navigation;

/// Registered name of the `PreUpdate` frame-reset and scene-unload capture system (`order::INPUT + 25`).
pub const SCENE_SYSTEM: &str = "nav_scene_events";
/// Registered name of the `FixedUpdate` staged map publication system (`order::EARLY + 10`).
pub const PUBLISH_SYSTEM: &str = "nav_publish";
/// Registered name of the `FixedUpdate` agent request submission system (`order::EARLY + 20`).
pub const AGENT_REQUESTS_SYSTEM: &str = "nav_agent_requests";
/// Registered name of the `FixedUpdate` deterministic search scheduler system (`order::EARLY + 30`).
pub const SEARCH_SYSTEM: &str = "nav_search";
/// Registered name of the `FixedUpdate` agent path-following and action event system (`order::EARLY + 40`).
pub const FOLLOW_SYSTEM: &str = "nav_follow";
/// Registered name of the `Update` background/cooperative build-job system (`order::LATE`).
pub const BUILD_JOBS_SYSTEM: &str = "nav_build_jobs";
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
    /// Configuration for the asynchronous / cooperative [`NavBuilds`] scheduler.
    pub build_config: BakeSchedulerConfig,
    /// Whether to install [`NavAgents`](crate::NavAgents) and the fixed-tick agent systems.
    pub agents: bool,
    /// Optional configuration enabling [`NavCarving`] and `nav_carve` background obstacle carving.
    pub carving: Option<CarveConfig>,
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
            build_config: BakeSchedulerConfig::default(),
            agents: false,
            carving: None,
            #[cfg(feature = "scripts")]
            scripts: false,
        }
    }

    /// Create a plugin using a custom [`NavConfig`].
    pub fn with_config(config: NavConfig) -> Self {
        Self {
            config,
            build_config: BakeSchedulerConfig::default(),
            agents: false,
            carving: None,
            #[cfg(feature = "scripts")]
            scripts: false,
        }
    }

    /// Enable the [`NavAgents`](crate::NavAgents) resource and `nav_agent_requests` / `nav_follow` systems.
    pub fn with_agents(mut self) -> Self {
        self.agents = true;
        self
    }

    /// Enable the [`NavCarving`] resource and `nav_carve` fixed-tick system (`order::EARLY + 15`).
    ///
    /// Without this option nothing is allocated and no carving system is scheduled.
    pub fn with_carving(mut self, config: CarveConfig) -> Self {
        self.carving = Some(config);
        self
    }

    /// Override the [`BakeSchedulerConfig`] used for [`NavBuilds`].
    pub fn with_build_config(mut self, build_config: BakeSchedulerConfig) -> Self {
        self.build_config = build_config;
        self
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
        engine.insert_resource(NavBuilds::new(self.build_config));
        if self.agents {
            engine.insert_resource(crate::agents::NavAgents::new());
        }
        if let Some(carve_cfg) = self.carving {
            engine.insert_resource(NavCarving::new(carve_cfg));
        }

        #[cfg(feature = "scripts")]
        let script_bridge = if self.scripts { crate::scripting::register(engine) } else { None };

        // Captures SceneUnloaded even on 0-step frames and resets per-frame telemetry.
        engine
            .add_system(Stage::PreUpdate, |cx| {
                let mut unloads: Vec<(u64, u32)> = Vec::new();
                let mut max_seq = 0u64;
                let track_scenes = cx.resources.get::<Navigation>().as_deref().is_some_and(Navigation::has_scene_maps)
                    || cx.resources.get::<NavBuilds>().is_some_and(|b| !b.is_empty());
                if track_scenes {
                    let last_seq = cx.resources.get::<Navigation>().as_deref().map_or(0, Navigation::last_scene_seq);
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
                        for &(_, scene_id) in &unloads {
                            nav.queue_scene_unload(scene_id);
                        }
                        nav.advance_scene_seq(max_seq);
                    }
                }
                if !unloads.is_empty()
                    && let Some(mut builds) = cx.resources.remove::<NavBuilds>()
                {
                    for &(_, scene_id) in &unloads {
                        builds.handle_scene_unloaded(scene_id);
                    }
                    if let Some(carving) = cx.resources.get_mut::<NavCarving>() {
                        for &(_, scene_id) in &unloads {
                            carving.handle_scene_unloaded(scene_id, &mut builds);
                        }
                    }
                    cx.resources.insert(builds);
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

        if self.carving.is_some() {
            engine.add_system(Stage::FixedUpdate, run_carve_tick).order(order::EARLY + 15).name(CARVE_SYSTEM);
        }

        if self.agents {
            engine.add_system(Stage::FixedUpdate, crate::agents::run_agent_requests).order(order::EARLY + 20).name(AGENT_REQUESTS_SYSTEM);
        }

        engine
            .add_system(Stage::FixedUpdate, |cx| {
                if let Some(nav) = cx.resources.get_mut::<Navigation>() {
                    nav.advance_tick();
                }
            })
            .order(order::EARLY + 30)
            .name(SEARCH_SYSTEM);

        if self.agents {
            engine.add_system(Stage::FixedUpdate, crate::agents::run_follow).order(order::EARLY + 40).name(FOLLOW_SYSTEM);
        }

        engine
            .add_system(Stage::Update, |cx| {
                if cx.resources.get::<NavBuilds>().as_deref().is_none_or(NavBuilds::is_empty) {
                    return;
                }
                let Some(mut builds) = cx.resources.remove::<NavBuilds>() else {
                    return;
                };
                if !builds.is_empty()
                    && let Some(nav) = cx.resources.get_mut::<Navigation>()
                {
                    builds.advance(nav);
                }
                cx.resources.insert(builds);
            })
            .order(order::LATE)
            .name(BUILD_JOBS_SYSTEM);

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
