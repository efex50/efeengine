//! Server-authoritative multiplayer for efeengine: state replication with per-client
//! acknowledged deltas, tick-tagged inputs, client prediction with reconciliation, remote
//! interpolation, and system sides (`#[server_system]`, `#[client_system]`,
//! `#[hybrid_system]`).
//!
//! Everything lives in resources added by [`MultiplayerPlugin`]; see `structure.md`.

// Host access only through `efeengine_platform` (docs/PLATFORM.md, "Boundary").
#![cfg_attr(not(test), deny(clippy::disallowed_methods, clippy::disallowed_types))]
// A panic takes the game down: handle the case, or `expect` with the invariant named.
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod client;
mod error;
mod history;
mod input;
mod interpolation;
mod link;
mod plugin;
pub mod replication;
pub mod rooms;
mod server;
pub mod side;
mod sim;
mod smoothing;
pub mod transport;

pub use client::{ClientSession, ClientStats, ClientStatus, LocalInput};
pub use efe_net_protocol as protocol;
pub use efe_net_protocol::{Limits, Reader, Reason, WireError, Writer};
/// Re-exported for the expansions of the system macros.
#[doc(hidden)]
pub use efeengine_core;
pub use efeengine_macros::{client_system, hybrid_system, register_systems, server_system};
pub use error::NetError;
pub use input::{InputInfo, NetInput};
pub use plugin::{Config, MultiplayerPlugin, NET_CAPTURE, NET_RECEIVE, NET_SIMULATE, NetAppExt};
pub use replication::{NetId, Replicate, Replicated, Replication};
pub use server::{PeerStats, Relevance, ServerSession};
pub use side::Role;
pub use sim::SimStep;
pub use smoothing::Smoothing;
pub use transport::admission::{PeerAuthenticator, PeerIdentities, PeerIdentity};
pub use transport::{Channel, Framing, PeerId, Transport, TransportError, TransportEvent};
