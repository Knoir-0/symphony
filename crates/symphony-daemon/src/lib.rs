//! `symphony-daemon` library — loopback HTTP control plane, mesh runtime integration,
//! and OS service installers (`launchd` on macOS, `systemd --user` on Linux) for Symphony.

pub mod automations_api;
pub mod checkpoints_api;
pub mod error_log_layer;
pub mod http_api;
pub mod scheduler;
pub mod service;
pub mod skills_api;

use symphony_core::config::SymphonyPaths;
use symphony_core::crypto::{MeshCredentialStore, MeshCredentials};
use symphony_core::domain::NodeId;
use symphony_core::Result;

/// Loads or bootstraps local Mesh Root CA & node mTLS credentials via OS Keychain
/// (`macOS Keychain` / `Linux Secret Service`) with automatic `0600` file fallback.
pub fn load_or_bootstrap_node_credentials(
    paths: &SymphonyPaths,
    node_id: &NodeId,
) -> Result<MeshCredentials> {
    let store = MeshCredentialStore::open(&paths.certs_dir)?;
    store.load_or_bootstrap(node_id, &[])
}

#[cfg(test)]
mod tests;
