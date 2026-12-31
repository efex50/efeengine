//! Engine plugin installing [`NativeHost`] as both a resource and scripting's external provider factory.

use efeengine_core::prelude::{Engine, Plugin};

use crate::loader::{NativeHost, NativeHostConfig};

/// Opt-in plugin that enables in-process loading of explicitly approved format 3 native mods.
///
/// Adding this plugin does **not** approve any mod by itself: every native mod still requires
/// explicit host `BoundConsent` (`NativeMode::InProcess`) bound to its package and library hashes.
#[derive(Clone, Debug, Default)]
pub struct NativeHostPlugin {
    /// Host staging and image-limit configuration.
    pub config: NativeHostConfig,
}

impl NativeHostPlugin {
    /// Creates a plugin with default staging and mapped-image limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a plugin with custom configuration.
    pub fn with_config(config: NativeHostConfig) -> Self {
        Self { config }
    }
}

impl Plugin for NativeHostPlugin {
    fn name(&self) -> &str {
        "efe-native-host"
    }

    fn build(&self, engine: &mut Engine) {
        let host = NativeHost::new(self.config.clone());
        engine.insert_resource(host.clone());
        engine.scripting_mut().set_external_provider_factory(Box::new(host));
    }
}
