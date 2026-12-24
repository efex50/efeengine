//! Rooms: independent worlds on one server, each with its own clients.
//!
//! The server side is [`RoomServer`], the client side [`RoomClient`]. Both resolve scene names
//! against a [`SceneCatalogue`] of their own; a name received from the network only selects an
//! entry of it.

mod client;
mod pipe;
mod server;

use std::collections::BTreeMap;
use std::sync::Arc;

use efeengine_core::engine::Engine;

pub use client::{RoomClient, RoomError, RoomEvent};
pub use efe_net_protocol::{JoinTarget, RoomReason};
pub use server::{RoomServer, RoomSpec, RoomsConfig};

pub type RoomId = u64;

/// The room an engine simulates (a server room's engine has it as a resource), or the room a
/// client is in. On a client `seed` is 0: it is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInfo {
    pub id: RoomId,
    pub kind: String,
    pub scene: String,
    pub seed: u64,
}

type SceneLoader = Arc<dyn Fn(&mut Engine) -> Result<(), String> + Send + Sync>;

/// The scenes this program knows, by name. On the server a loader builds the shared simulation
/// content of a room; on a client it may only add local content (decoration), since replicated
/// entities come from the server.
#[derive(Clone, Default)]
pub struct SceneCatalogue(BTreeMap<String, SceneLoader>);

impl SceneCatalogue {
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with(mut self, name: impl Into<String>, load: impl Fn(&mut Engine) -> Result<(), String> + Send + Sync + 'static) -> Self {
        self.0.insert(name.into(), Arc::new(load));
        self
    }

    /// A scene from RON text shipped with the program.
    #[must_use]
    pub fn with_ron(self, name: impl Into<String>, text: impl Into<String>) -> Self {
        let text = text.into();
        self.with(name, move |engine| engine.load_scene_str(&text).map(drop).map_err(|e| e.to_string()))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    fn load(&self, name: &str, engine: &mut Engine) -> Result<(), String> {
        self.0.get(name).ok_or_else(|| format!("unknown scene `{name}`"))?(engine)
    }
}
