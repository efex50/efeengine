//! Authenticated, encrypted UDP [`Transport`] backed by upstream `renet` and `renet_netcode`.
//!
//! Native only and gated behind the `renet` Cargo feature. Messages use [`Framing::Whole`](super::Framing::Whole):
//! `renet` handles slicing and reliability on [`Channel::Control`](super::Channel::Control),
//! slices large unreliable [`Channel::State`](super::Channel::State) messages without promoting
//! them to `Control`, keeps [`Channel::Input`](super::Channel::Input) within one datagram, and
//! `renet_netcode` handles encrypted transport and connection authentication.

mod channels;
mod client;
mod config;
mod events;
pub mod issuer;
mod server;

pub use client::RenetClientTransport;
pub use config::{
    ConnectTokenBytes, LocalTokenConfig, MAX_CONNECT_TOKEN_BYTES, RenetClientConfig, RenetDisconnectReason, RenetError, RenetLimits,
    RenetServerConfig, ServerKey, local_connect_token,
};
pub use issuer::{IssueError, IssuedToken, IssuerConfig, issue_connect_token};
pub use server::{RenetAdmission, RenetServerTransport};

/// The only peer a [`RenetClientTransport`] knows.
pub const SERVER: super::PeerId = super::PeerId(0);
