//! `renet_netcode` connect-token issuance for authorized admissions (native only).
//!
//! Lives under `transport::renet` so the module graph stays acyclic (`renet` -> `admission`).
//! Public deployments must run this on a separate trusted backend so clients never hold the
//! server's private key.

use std::net::SocketAddr;
use std::time::Duration;

use crate::transport::admission::Admission;
pub use crate::transport::admission::issuer::IssueError;

use super::config::{ConnectTokenBytes, LocalTokenConfig, RenetError, ServerKey, local_connect_token};

/// Configuration for issuing short-lived `renet_netcode` connect tokens.
///
/// `Debug` output redacts the server private key.
#[derive(Clone)]
pub struct IssuerConfig {
    pub protocol_id: u64,
    pub server_addresses: Vec<SocketAddr>,
    /// Netcode inactivity timeout in seconds, independent of credential expiry.
    pub timeout_seconds: i32,
    /// Maximum token lifetime accepted by this issuer (recommended: 30 seconds).
    pub token_ttl_secs: u64,
    /// Private key shared only with the game server and trusted issuer backend.
    pub private_key: ServerKey,
}

impl std::fmt::Debug for IssuerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuerConfig")
            .field("protocol_id", &self.protocol_id)
            .field("server_addresses", &self.server_addresses)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("token_ttl_secs", &self.token_ttl_secs)
            .field("private_key", &self.private_key)
            .finish()
    }
}

/// Issued connect token wrapped in [`ConnectTokenBytes`] (redacted `Debug`, zeroed on drop).
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedToken {
    pub token: ConnectTokenBytes,
    pub expires_at: u64,
}

impl std::fmt::Debug for IssuedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedToken").field("token", &self.token).field("expires_at", &self.expires_at).finish()
    }
}

fn map_renet_err(err: RenetError) -> IssueError {
    match err {
        RenetError::InvalidConfig(msg) => IssueError::InvalidConfig(msg),
        RenetError::InvalidToken(msg) => IssueError::InvalidAdmission(msg),
        RenetError::Platform(msg) | RenetError::Io(msg) => IssueError::Platform(msg),
    }
}

/// Issue a short-lived, encrypted `renet_netcode` connect token embedding `EFAD` user data for
/// `admission`.
pub fn issue_connect_token(config: &IssuerConfig, admission: &Admission, now: Duration) -> Result<IssuedToken, IssueError> {
    if config.token_ttl_secs == 0 {
        return Err(IssueError::InvalidConfig("token_ttl_secs must be greater than zero"));
    }
    if config.timeout_seconds <= 0 {
        return Err(IssueError::InvalidConfig("timeout_seconds must be greater than zero"));
    }
    if admission.connection_id == 0 {
        return Err(IssueError::InvalidAdmission("connection_id must be non-zero"));
    }
    let now_secs = now.as_secs();
    let Some(expire_seconds) = admission.expires_at.checked_sub(now_secs) else {
        return Err(IssueError::InvalidAdmission("admission has already expired"));
    };
    if expire_seconds == 0 {
        return Err(IssueError::InvalidAdmission("admission expires immediately"));
    }
    if expire_seconds > config.token_ttl_secs {
        return Err(IssueError::InvalidAdmission("admission lifetime exceeds issuer token_ttl_secs"));
    }
    let efad = admission.encode_efad()?;
    let token = local_connect_token(
        &config.private_key,
        LocalTokenConfig {
            protocol_id: config.protocol_id,
            client_id: admission.connection_id,
            expire_seconds,
            timeout_seconds: config.timeout_seconds,
            server_addresses: config.server_addresses.clone(),
            user_data: Some(efad),
            current_time: Some(now),
        },
    )
    .map_err(map_renet_err)?;
    Ok(IssuedToken { token, expires_at: admission.expires_at })
}
