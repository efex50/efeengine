//! Scripts tab and provider diagnostics for the debug menu.

use efeengine_core::prelude::*;
use efeengine_core::scripting::{ModuleInfo, ProviderDiagnostics, ScriptBackend, ScriptStats, Scripting};

use super::shared::{module_row, setting_row};
use crate::debug_types::{DEBUG_MENU_VIEW, DebugMsg, DebugState, DebugTab};
use crate::{Size, UiViews, column, row, view::*};

pub(super) fn install(engine: &mut Engine) {
    engine.scripting_mut().set_provider_stats_enabled(true);
    engine.insert_resource(ScriptsClock(f32::INFINITY));
    engine.insert_resource(ScriptsInfo::default());
    engine.add_system(Stage::Update, scripts_update).name("debug_menu_scripts");
}

/// How often (seconds) the Scripts tab reads the engine.
const SCRIPTS_REFRESH: f32 = 0.5;

/// A copy of the scripting state for the Scripts tab, refreshed at most twice a second while that
/// tab is showing (so the view stays cheap). A resource.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptsInfo {
    /// Whether the snapshot was ever filled (false: nothing read yet).
    pub read: bool,
    pub backend: ScriptBackend,
    /// The `jit` feature is compiled in and the target supports it.
    pub jit_available: bool,
    pub stats: ScriptStats,
    /// Every module slot, loaded or not, in id order.
    pub modules: Vec<ModuleInfo>,
    /// Call measurements and selected provider modes.
    pub providers: Vec<ProviderDiagnostics>,
    /// Seconds since the last refresh, as of that refresh (so 0; infinite while the tab is not
    /// showing: the next show reads at once). Not advanced between refreshes.
    pub age: f32,
}

impl Default for ScriptsInfo {
    fn default() -> Self {
        ScriptsInfo {
            read: false,
            backend: ScriptBackend::default(),
            jit_available: false,
            stats: ScriptStats::default(),
            modules: Vec::new(),
            providers: Vec::new(),
            age: f32::INFINITY,
        }
    }
}

impl ScriptsInfo {
    /// Loaded modules.
    pub fn loaded(&self) -> usize {
        self.modules.iter().filter(|m| m.loaded).count()
    }
    /// Loaded modules that run on the JIT.
    pub fn on_jit(&self) -> usize {
        self.modules.iter().filter(|m| m.loaded && m.jit).count()
    }
}

/// Copies the scripting state into [`ScriptsInfo`]: only while the window shows the Scripts tab, and
/// at most every [`SCRIPTS_REFRESH`] seconds (at once when the tab was just opened).
fn scripts_update(cx: &mut Ctx) {
    let shown = cx.resources.get::<UiViews>().is_some_and(|v| v.is_enabled(DEBUG_MENU_VIEW))
        && cx.resources.get::<DebugState>().is_some_and(|s| s.tab == DebugTab::Scripts);
    let dt = cx.time.delta();
    // The age lives in a private resource: writing `ScriptsInfo` every frame would wake the view.
    let age = {
        let Some(clock) = cx.resources.get_mut::<ScriptsClock>() else { return };
        clock.0 = if shown { clock.0 + dt } else { f32::INFINITY };
        clock.0
    };
    if !shown || age < SCRIPTS_REFRESH {
        // Hidden: the next show reads at once (the view is woken when the tab or window changes).
        if !shown
            && cx.resources.get::<ScriptsInfo>().is_some_and(|i| i.age.is_finite())
            && let Some(info) = cx.resources.get_mut::<ScriptsInfo>()
        {
            info.age = f32::INFINITY;
        }
        return;
    }
    refresh_scripts(cx);
}

/// Reads the scripting state into [`ScriptsInfo`] and restarts the refresh timer.
pub(super) fn refresh_scripts(cx: &mut Ctx) {
    if let Some(clock) = cx.resources.get_mut::<ScriptsClock>() {
        clock.0 = 0.0;
    }
    let Some(info) = cx.resources.get_mut::<ScriptsInfo>() else { return };
    info.age = 0.0;
    let sc = &*cx.scripting;
    info.read = true;
    info.backend = sc.backend();
    info.jit_available = Scripting::jit_available();
    info.stats = sc.stats();
    info.modules = sc.modules();
    info.providers = sc.provider_stats();
}

/// Seconds since the Scripts tab last read the engine.
struct ScriptsClock(f32);

pub(super) fn scripts_tab(info: &ScriptsInfo) -> El<DebugMsg> {
    let jit = if !info.jit_available {
        "not compiled in".to_string()
    } else {
        format!("compiled in, {} of {} modules active", info.on_jit(), info.loaded())
    };
    let st = &info.stats;
    let choose = |label: &str, key: &str, b: ScriptBackend| {
        let btn = button(label).key(key).class("tab").on_click(DebugMsg::SetBackend(b));
        if info.backend == b { btn.class("tab-active") } else { btn }
    };
    // Without the JIT every choice runs the interpreter, so the switch is replaced by a note.
    let backend_control = if info.jit_available {
        row![
            choose("Interpreter", "b_interp", ScriptBackend::Interpreter),
            choose("Auto", "b_auto", ScriptBackend::Auto),
            choose("JIT", "b_jit", ScriptBackend::Jit),
        ]
        .key("control")
    } else {
        row![text("JIT not compiled in (build with --jit)").class("muted").key("no_jit")].key("control")
    };
    let no_grant = info.modules.iter().filter(|m| m.loaded && !m.jit_allowed).count();
    let mut col = column![
        setting_row("backend", "Backend", backend_control),
        setting_row("jit", "JIT", text(jit)),
        setting_row("lanes", "Lanes (last run)", text(st.lanes.to_string())),
        setting_row("conflicts", "Write conflicts", text(st.write_conflicts.to_string())),
        setting_row("overflows", "Spawn overflows", text(st.spawn_overflows.to_string())),
        setting_row("dropped", "Dropped events", text(st.dropped_events.to_string())),
        text(format!("Modules ({} loaded of {})", info.loaded(), info.modules.len())).key("modules_title").class("wire-row").bold(true),
        container().class("separator").key("sep_modules"),
    ]
    .width(Size::Fill);
    if info.modules.is_empty() {
        col = col.child(text("(no scripts or mods loaded)").class("muted").class("wire-row").key("empty"));
    }
    if info.jit_available && info.backend != ScriptBackend::Interpreter && no_grant > 0 {
        col = col.child(
            text(format!("{no_grant} mod(s) stay interpreted: no jit grant (Grant::jit)")).class("muted").class("wire-row").key("no_grant"),
        );
    }
    for m in &info.modules {
        col = col.child(module_row(m).key(format!("m{}", m.id.0)));
    }
    if !info.providers.is_empty() {
        col = col.child(provider_table(&info.providers));
    }
    scroll().width(Size::Fill).height(Size::Fill).key("scripts").child(col)
}

fn provider_table(providers: &[ProviderDiagnostics]) -> El<DebugMsg> {
    column().width(Size::Fill).key("providers").child(text("Providers").bold(true)).children(providers.iter().map(|provider| {
        let backend = provider.backend.map_or("efvm", |backend| backend.as_str());
        let reason = provider.reason.map_or("script provider", |reason| reason.as_str());
        let mut row = column()
            .key(format!("p{}", provider.module.0))
            .child(
                text(format!(
                    "{} · {} · {} ({reason}){}",
                    provider.name,
                    provider.mode.as_str(),
                    backend,
                    if provider.available { "" } else { " · unavailable" }
                ))
                .bold(true),
            )
            .child(text(format!(
                "Calls {} · Refused {} · Bytes in {} / out {}",
                provider.calls, provider.refused_calls, provider.bytes_in, provider.bytes_out
            )))
            .child(text(format!(
                "Total {:.3} ms · Longest {:.3} ms",
                provider.total_time.as_secs_f64() * 1000.0,
                provider.max_call_time.as_secs_f64() * 1000.0
            )));
        if let Some(error) = provider.last_error {
            row = row.child(text(format!("Last error · {error}")));
        }
        row
    }))
}
