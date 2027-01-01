//! Engine-written capability catalog for game consent UIs (package D0).
//!
//! Leaf module describing every built-in namespace, shader permission, `jit`, and `native`.

use efemod::NATIVE_WARNING;

/// Canonical permission id for in-process native code execution.
///
/// Scoped per package inside [`BoundConsent`](super::BoundConsent); never granted by any
/// [`Preset`](super::Preset).
pub const NATIVE_PERMISSION: &str = "native";

/// Risk classification for a capability displayed by a game's consent UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RiskLevel {
    /// Routine, bounded, or sandboxed capability.
    Normal,
    /// Powerful capability that can read sensitive input, destabilize the GPU, or run unrestricted code.
    Dangerous,
    /// Host-controlled capability never granted to user-provided mods.
    EngineOnly,
}

/// Engine-written description of one capability for game consent UIs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityInfo {
    /// Canonical permission identifier (for example `"engine.log"`, `"shader.loops"`, `"native"`).
    pub id: String,
    /// Risk level assigned by the engine.
    pub risk: RiskLevel,
    /// Plain-language engine-written explanation of what granting this capability permits.
    pub description: String,
}

/// Returns the engine-written capability catalog for game consent UIs.
///
/// The description for [`NATIVE_PERMISSION`] states plainly that an in-process native mod gets
/// the same access to the computer as the game.
pub fn capability_catalog() -> Vec<CapabilityInfo> {
    let entry =
        |id: &str, risk: RiskLevel, description: &str| CapabilityInfo { id: id.to_string(), risk, description: description.to_string() };
    vec![
        entry("engine.log", RiskLevel::Normal, "Writes `[mod]`-prefixed lines to the engine log."),
        entry("engine.math", RiskLevel::Normal, "Pure scalar math helpers with no state or side effects."),
        entry("engine.time", RiskLevel::Normal, "Read-only frame timing (delta, elapsed time, frame counter, fixed delta)."),
        entry("engine.random", RiskLevel::Normal, "Isolated per-mod random number stream that cannot affect other mods."),
        entry("engine.mods", RiskLevel::Normal, "Read-only access to the mod's own package assets and `[meta]` table."),
        entry("buke", RiskLevel::Normal, "Büke runtime support limited to the mod's own quota-checked heap."),
        entry("engine.shader", RiskLevel::Normal, "Shader control entry points (every shader stage is still gated by `shader.*`)."),
        entry("audio", RiskLevel::Normal, "Plays and controls sounds through the engine audio subsystem."),
        entry("ui", RiskLevel::Normal, "Creates and updates in-game UI widgets."),
        entry("video", RiskLevel::Normal, "Decodes and presents video playback through the engine video subsystem."),
        entry("physics2d", RiskLevel::Normal, "Queries and drives 2D physics bodies inside the game world."),
        entry("physics3d", RiskLevel::Normal, "Queries and drives 3D physics bodies inside the game world."),
        entry("engine.particles2d", RiskLevel::Normal, "Creates and updates 2D particle emitters."),
        entry("engine.text2d", RiskLevel::Normal, "Measures and draws 2D text."),
        entry("nav", RiskLevel::Normal, "Finds paths, places obstacles, and builds navigation maps of its own."),
        entry("engine.world", RiskLevel::Dangerous, "Creates, inspects, and modifies entities and components in the game world."),
        entry("engine.input", RiskLevel::Dangerous, "Reads player keyboard, mouse, touch, and gamepad input."),
        entry("engine.events", RiskLevel::Dangerous, "Sends and receives script events across allowed namespaces."),
        entry("engine.script", RiskLevel::Dangerous, "Interacts with loaded scripts and entity script attachments."),
        entry("console", RiskLevel::Dangerous, "Reads console state or invokes registered console commands."),
        entry(
            "engine.native",
            RiskLevel::Dangerous,
            "Loads, unloads, and calls the mod's own already-approved native library. Never grants native execution without explicit content-bound approval.",
        ),
        entry("shader.vertex", RiskLevel::Normal, "Runs custom vertex shader stages."),
        entry("shader.fragment", RiskLevel::Normal, "Runs custom fragment shader stages."),
        entry("shader.compute", RiskLevel::Normal, "Runs custom compute shader stages."),
        entry("shader.textures", RiskLevel::Normal, "Declares and samples textures in sprite shaders."),
        entry(
            "shader.loops",
            RiskLevel::Dangerous,
            "Allows loops in shader code. A long or endless loop can freeze or crash the graphics driver for the whole computer.",
        ),
        entry(
            "jit",
            RiskLevel::EngineOnly,
            "Compiles script bytecode to native machine code via the engine JIT. Only permitted for game-shipped mods, never for user-provided mods.",
        ),
        entry(NATIVE_PERMISSION, RiskLevel::Dangerous, NATIVE_WARNING),
    ]
}

/// Looks up one capability in [`capability_catalog`] by exact id.
pub fn capability_info(id: &str) -> Option<CapabilityInfo> {
    capability_catalog().into_iter().find(|c| c.id == id)
}
