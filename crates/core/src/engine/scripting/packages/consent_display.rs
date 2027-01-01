//! Plain-text display and permission catalog for host consent.

use efemod::{ModInspection, Permissions, ShaderPermissions};
use serde::{Deserialize, Serialize};

use super::{Grant, capability_info};

/// Risk level presented to the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// Sandboxed, routine access.
    Low,
    /// Access to game subsystems or elevated resource limits.
    Medium,
    /// Sensitive or potentially disruptive access.
    High,
    /// Full access to the computer as the game.
    FullAccess,
}

/// One requested script capability. Treat all strings as plain text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConsentPermission {
    /// Stable capability id.
    pub id: String,
    /// Engine-assigned risk level.
    pub risk: RiskLevel,
    /// Default label.
    pub default_title: String,
    /// Default explanation. A launcher can translate it by id.
    pub default_text: String,
}

/// Requested limits and host limits shown for this request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentLimits {
    /// Mod-requested VM units per frame.
    pub requested_budget: Option<u64>,
    /// Mod-requested memory in 64 KiB pages.
    pub requested_pages: Option<u32>,
    /// Host VM units per frame.
    pub budget: u64,
    /// Host memory in 64 KiB pages.
    pub memory_pages: u32,
    /// Host component count limit.
    pub max_component_types: u32,
    /// Host byte limit per component.
    pub max_component_size: u32,
    /// Host Büke heap byte limit.
    pub max_heap_bytes: u64,
    /// Host live object count limit.
    pub max_objects: u32,
    /// Host byte limit per string or byte buffer.
    pub max_string_bytes: u32,
    /// Host entry limit per list or dictionary.
    pub max_collection_len: u32,
}

/// Cleans untrusted text for single-line plain-text display, with a visible truncation marker.
pub fn consent_plain_text(text: &str) -> String {
    const LIMIT: usize = 160;
    let mut visible = text.chars().filter(|&c| {
        !c.is_control()
            && !matches!(c,
            '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180b}'..='\u{180f}' |
            '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' |
            '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' |
            '\u{e0000}'..='\u{e0fff}')
    });
    let mut out = String::new();
    for c in visible.by_ref().take(LIMIT) {
        out.push(c);
    }
    if visible.next().is_some() {
        out.pop();
        out.push('…');
    }
    if out.trim().is_empty() { "—".into() } else { out }
}

pub(super) fn permissions(inspection: &ModInspection, grant: &Grant, user_provided: bool) -> (Vec<ConsentPermission>, ConsentLimits) {
    use super::RiskLevel as CatalogRisk;

    let Permissions { namespaces, budget, memory_pages, shader, native } = &inspection.manifest.permissions;
    let ShaderPermissions { vertex, fragment, compute, loops, textures } = *shader;
    let Grant {
        namespaces: granted_namespaces,
        budget: granted_budget,
        memory_pages: granted_pages,
        max_component_types,
        max_component_size,
        jit,
        max_heap_bytes,
        max_objects,
        max_string_bytes,
        max_collection_len,
        shader: granted_shader,
    } = grant;
    // Requested permissions stay visible even when the host restricts them.
    let _ = (granted_namespaces, granted_shader);
    let mut ids = namespaces.clone();
    ids.extend(
        [
            ("shader.vertex", vertex),
            ("shader.fragment", fragment),
            ("shader.compute", compute),
            ("shader.loops", loops),
            ("shader.textures", textures),
            ("native", *native),
            ("jit", *jit && !user_provided),
            ("limits.budget", budget.is_some()),
            ("limits.memory_pages", memory_pages.is_some()),
        ]
        .into_iter()
        .filter(|(_, requested)| *requested)
        .map(|(id, _)| id.to_owned()),
    );
    ids.sort();
    ids.dedup();
    let items = ids
        .into_iter()
        .map(|id| {
            let info = capability_info(&id);
            let (risk, title, description) = match id.as_str() {
                "native" => (RiskLevel::FullAccess, "Native code", efemod::NATIVE_WARNING.to_owned()),
                "limits.budget" => (RiskLevel::Medium, "Script work limit", "Requests a limit on script work per frame.".into()),
                "limits.memory_pages" => (RiskLevel::Medium, "Script memory limit", "Requests a limit on script memory.".into()),
                _ => match info {
                    Some(info) => {
                        let risk = match info.risk {
                            CatalogRisk::Normal => RiskLevel::Low,
                            CatalogRisk::Dangerous | CatalogRisk::EngineOnly => RiskLevel::High,
                        };
                        (risk, permission_title(&id), info.description)
                    }
                    None => (RiskLevel::High, id.as_str(), "Uses an API provided by this game or a plugin.".into()),
                },
            };
            ConsentPermission { id: consent_plain_text(&id), risk, default_title: consent_plain_text(title), default_text: description }
        })
        .collect();
    let limits = ConsentLimits {
        requested_budget: *budget,
        requested_pages: *memory_pages,
        budget: *granted_budget,
        memory_pages: *granted_pages,
        max_component_types: *max_component_types,
        max_component_size: *max_component_size,
        max_heap_bytes: *max_heap_bytes,
        max_objects: *max_objects,
        max_string_bytes: *max_string_bytes,
        max_collection_len: *max_collection_len,
    };
    (items, limits)
}

fn permission_title(id: &str) -> &str {
    match id {
        "engine.log" => "Game log",
        "engine.math" => "Math functions",
        "engine.time" => "Frame timing",
        "engine.random" => "Random numbers",
        "engine.mods" => "Own mod files and metadata",
        "buke" => "Büke script runtime",
        "engine.shader" => "Shader controls",
        "audio" => "Game audio",
        "ui" => "Game interface",
        "video" => "Video playback",
        "physics2d" => "2D physics",
        "physics3d" => "3D physics",
        "engine.particles2d" => "2D particles",
        "engine.text2d" => "2D text",
        "nav" => "Path finding",
        "engine.world" => "Game world access",
        "engine.input" => "Player input",
        "engine.events" => "Script events",
        "engine.script" => "Script controls",
        "console" => "Game console",
        "engine.native" => "Own approved native library",
        "shader.vertex" => "Vertex shaders",
        "shader.fragment" => "Fragment shaders",
        "shader.compute" => "Compute shaders",
        "shader.textures" => "Shader textures",
        "shader.loops" => "Shader loops",
        "jit" => "Compile scripts to machine code",
        other => other,
    }
}
