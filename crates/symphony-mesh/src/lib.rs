//! `symphony-mesh` — mDNS `_symphony._tcp.local` discovery, QR/PIN pairing ceremony,
//! mutual TLS 1.3 HTTP/2 + WebSocket peer transport, remote chat routing, and LAN Peer Model Cache (Phase 2).

pub mod agent_chat;
mod chat_routing;
pub mod checkpoints;
pub mod discovery;
mod goals_facade;
pub mod orchestrator_bridge;
pub mod pairing;
mod peer_sync;
mod subagent_runner;
#[cfg(test)]
mod tests;
pub mod transport;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use symphony_core::crypto::{MeshCredentialStore, MeshCredentials, NodeIdentity};
use symphony_core::domain::{
    ActiveAutomationRunSnapshot, AutomationRun, AutomationTriggerSource, CapabilityManifest,
    IdlePolicyConfig, NodeCapability, NodeId, NodeLifecycleState, PeerSyncScope, PlatformTarget,
    SharedExternalProvider,
};
use symphony_core::protocol::{MdnsTxtRecord, YieldEvent, DEFAULT_MESH_PORT, MDNS_SERVICE_TYPE};
use symphony_core::{Result, SymphonyError};
use symphony_idle::{IdleRuntimeStatus, IdleTransitionEvent};
use symphony_inference::{LanBlobCandidate, LanBlobSource, LocalInferenceRuntime};
use symphony_orchestrator::OrchestratorEngine;
use tokio_util::sync::CancellationToken;
use tracing::info;
use uuid::Uuid;

use crate::peer_sync::{push_coalesced_live_event, LiveEventFanoutDispatcher};

pub use agent_chat::SendChatTurnRequest;
pub use discovery::{detect_primary_lan_ip, MdnsDiscoveryService};
pub use orchestrator_bridge::{RemoteExecRpcRequest, RemoteExecRpcResponse};
pub use pairing::{
    render_pairing_qr_svg, JoinAuthMethod, JoinMeshRequest, PairJoinRequest, PairJoinResponse,
    PairingSessionBook, PairingTicketWithQr,
};
pub use transport::{
    build_mtls_http_client, build_pairing_http_client, probe_mtls_websocket_roundtrip,
    spawn_mtls_mesh_server, ActiveChatStreamSnapshot, AuthenticatedPeer, BundleSyncAck,
    ChatSyncDigest, GoalReadStateEntry, GoalReadStateSyncPayload, LanCachedModelBlob,
    MeshLiveChatEvent, NodeAnnouncementBundle, RemoteAbortRequest, RemoteAbortResponse,
    RemoteActiveAutomationRunsPayload, RemoteAgentChatRequest, RemoteAgentChatSseEvent,
    RemoteAutomationCancelResponse, RemoteChatDonePayload, RemoteChatRequest, RemoteChatSseEvent,
    RemoteLiveChatEventsBatch, RemoteSubtaskRequest, RemoteSubtaskSseEvent,
    ResolvePermissionApprovalMeshRequest, YieldAckResponse,
};

/// Boxed future returned by [`AutomationSyncDelegate`] methods.
pub type BoxAutomationFuture<T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send>>;

/// Delegate registered by `AutomationScheduler` so `symphony-mesh` can dispatch remote
/// manual runs/cancellations and propagate synced changes to local UI subscribers
/// without a circular dependency on `symphony-daemon`.
pub trait AutomationSyncDelegate: Send + Sync {
    fn active_local_runs(&self) -> Vec<ActiveAutomationRunSnapshot>;
    fn trigger_local_automation(
        &self,
        automation_id: Uuid,
        trigger: AutomationTriggerSource,
    ) -> BoxAutomationFuture<AutomationRun>;
    fn cancel_local_automation(&self, automation_id: Uuid) -> BoxAutomationFuture<bool>;
    fn notify_automation_synced(&self, automation_id: Uuid);
    fn notify_automation_deleted(&self, automation_id: Uuid);
}

/// Discovered LAN peer before or after mutual TLS pairing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub txt: MdnsTxtRecord,
    pub addresses: Vec<SocketAddr>,
    pub paired: bool,
}

/// Configuration for the local mDNS + mTLS mesh endpoint.
#[derive(Debug, Clone)]
pub struct MeshEndpointConfig {
    pub bind_addr: SocketAddr,
    pub service_type: &'static str,
    pub static_peers: Vec<SocketAddr>,
    pub enable_mdns: bool,
}

impl Default for MeshEndpointConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_MESH_PORT)),
            service_type: MDNS_SERVICE_TYPE,
            static_peers: Vec::new(),
            enable_mdns: true,
        }
    }
}

/// Builds the pre-authentication mDNS TXT record for `identity`.
pub fn build_local_txt_record(identity: &NodeIdentity) -> MdnsTxtRecord {
    MdnsTxtRecord::new(identity.node_id.clone(), identity.mesh_fingerprint.clone())
}

/// Trait implemented by mDNS/static LAN peer browsers.
pub trait PeerDiscovery: Send + Sync {
    fn local_node_id(&self) -> &NodeId;
    fn discovered_peers(&self) -> Result<Vec<DiscoveredPeer>>;
}

/// Quick-select compute sharing preset in the Mesh & Compute Fleet UI (`PLAN.md` §8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleSharePreset {
    PluggedInOnly,
    AlwaysWhenIdle,
    Paused,
}

impl IdleSharePreset {
    pub fn from_policy(policy: &IdlePolicyConfig) -> Self {
        if !policy.share_enabled {
            Self::Paused
        } else if policy.require_ac_power {
            Self::PluggedInOnly
        } else {
            Self::AlwaysWhenIdle
        }
    }
}

/// Summary of the local node surfaced in the Mesh & Compute Fleet UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetLocalNodeView {
    pub manifest: CapabilityManifest,
    pub platform: PlatformTarget,
    pub idle_policy: IdlePolicyConfig,
    pub idle_status: IdleRuntimeStatus,
    pub share_preset: IdleSharePreset,
    pub mesh_port: u16,
    pub mesh_bind_addr: String,
    pub primary_lan_endpoint: String,
    pub mesh_fingerprint: String,
    pub secret_backend: String,
    pub is_ca_issuer: bool,
    pub static_peers: Vec<String>,
    pub cached_models: Vec<LanCachedModelBlob>,
}

/// Active elected Conductor across local + online paired peers (`PLAN.md` §6.1 & §8.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElectedConductorView {
    pub node_id: String,
    pub display_name: String,
    pub loaded_model: Option<String>,
    pub total_score: f64,
    pub is_local: bool,
}

/// Live telemetry & connection status for a paired LAN peer (`PLAN.md` §8.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedPeerStatusView {
    pub node_id: String,
    pub display_name: String,
    pub endpoint: Option<String>,
    pub cert_sha256: String,
    pub online: bool,
    pub latency_ms: Option<u32>,
    pub platform: PlatformTarget,
    pub is_ca_issuer: bool,
    pub manifest: Option<CapabilityManifest>,
    pub cached_models: Vec<LanCachedModelBlob>,
    #[serde(default)]
    pub shared_external_providers: Vec<SharedExternalProvider>,
    #[serde(default)]
    pub sync_scope: PeerSyncScope,
    #[serde(default)]
    pub remote_sync_scope: PeerSyncScope,
    pub last_seen_at: DateTime<Utc>,
}

/// Combined Mesh & Compute Fleet state returned to daemon HTTP API and Tauri UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetOverviewSnapshot {
    pub local_node: FleetLocalNodeView,
    pub elected_conductor: Option<ElectedConductorView>,
    pub paired_peers: Vec<PairedPeerStatusView>,
    pub discovered_unpaired: Vec<DiscoveredPeer>,
    #[serde(default)]
    pub recent_yield_events: Vec<YieldEvent>,
}

/// Request submitted to `MeshManager::dispatch_inference_subtask` (`PLAN.md` §5 & §6.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtaskDispatchRequest {
    pub prompt: String,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub preferred_worker_id: Option<String>,
}

/// Result of an inference subtask dispatched across the idle compute mesh, including any `<500ms` yield handoffs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtaskDispatchResult {
    pub task_id: Uuid,
    pub content: String,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    pub completed_by_node_id: String,
    pub completed_by_display_name: String,
    pub yield_history: Vec<YieldEvent>,
}

#[derive(Debug, Clone)]
pub(crate) struct LivePeerEntry {
    pub(crate) node_id: NodeId,
    pub(crate) cert_sha256: String,
    pub(crate) endpoint: SocketAddr,
    pub(crate) platform: PlatformTarget,
    pub(crate) is_ca_issuer: bool,
    pub(crate) manifest: CapabilityManifest,
    pub(crate) cached_models: Vec<LanCachedModelBlob>,
    pub(crate) shared_external_providers: Vec<SharedExternalProvider>,
    pub(crate) online: bool,
    pub(crate) latency_ms: Option<u32>,
    pub(crate) last_seen_at: DateTime<Utc>,
    pub(crate) last_inbound_at: Option<DateTime<Utc>>,
    pub(crate) last_subtask_completed_at: Option<DateTime<Utc>>,
    pub(crate) outbound_probe_failing: bool,
    pub(crate) remote_sync_scope: PeerSyncScope,
}

/// RAII lifecycle guard that guarantees `MeshLiveChatEvent::TurnFinished` is published (and
/// `active_chat_streams` is cleaned up) on every exit path, including early `?` returns, errors,
/// and task cancellation.
pub(crate) struct LiveTurnGuard {
    inner: Arc<MeshInner>,
    goal_id: Uuid,
    fanout_to_peers: bool,
    finished: bool,
}

impl LiveTurnGuard {
    pub(crate) fn start(
        inner: Arc<MeshInner>,
        goal_id: Uuid,
        origin_node_id: String,
        fanout_to_peers: bool,
    ) -> Self {
        inner.clear_goal_aborted(goal_id);
        inner.publish_live_chat_event(
            MeshLiveChatEvent::TurnStarted {
                goal_id,
                origin_node_id,
            },
            fanout_to_peers,
        );
        Self {
            inner,
            goal_id,
            fanout_to_peers,
            finished: false,
        }
    }

    pub(crate) fn finish(mut self, error: Option<String>) {
        self.finished = true;
        self.inner.publish_live_chat_event(
            MeshLiveChatEvent::TurnFinished {
                goal_id: self.goal_id,
                error,
            },
            self.fanout_to_peers,
        );
    }

    pub(crate) fn disarm(mut self) {
        self.finished = true;
    }
}

impl Drop for LiveTurnGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.inner.publish_live_chat_event(
                MeshLiveChatEvent::TurnFinished {
                    goal_id: self.goal_id,
                    error: Some("turn ended unexpectedly".into()),
                },
                self.fanout_to_peers,
            );
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AbortedGoalRecord {
    pub(crate) remote_origin: String,
    pub(crate) aborted_at: Instant,
    pub(crate) saw_turn_finished: bool,
}

/// Bounded in-memory cache of canonical non-system `AgentChatMessage` transcripts per `goal_id`
/// so follow-up user turns in an active thread replay the exact prior prompt prefix (including
/// `<turn_context>` and tool call/result turns) instead of busting the KV cache at `messages[1]`.
const MAX_CACHED_AGENT_TRANSCRIPTS: usize = 32;

#[derive(Debug, Clone)]
pub(crate) struct CachedAgentTranscript {
    pub(crate) last_persisted_msg_count: usize,
    pub(crate) last_persisted_msg_id: Option<Uuid>,
    pub(crate) read_only: bool,
    pub(crate) include_media: bool,
    pub(crate) last_used_at: Instant,
    pub(crate) messages: Vec<symphony_inference::AgentChatMessage>,
}

pub struct MeshInner {
    pub(crate) runtime: LocalInferenceRuntime,
    pub(crate) cred_store: MeshCredentialStore,
    pub(crate) credentials: RwLock<MeshCredentials>,
    pub(crate) server_tls_config: Arc<RwLock<Arc<ServerConfig>>>,
    pub(crate) pairing_book: PairingSessionBook,
    pub(crate) mdns: RwLock<MdnsDiscoveryService>,
    pub(crate) enable_mdns: bool,
    pub(crate) background_suspended: AtomicBool,
    pub(crate) sync_wakeup: tokio::sync::Notify,
    pub(crate) bound_addr: RwLock<SocketAddr>,
    pub(crate) live_peers: RwLock<BTreeMap<NodeId, LivePeerEntry>>,
    pub(crate) recent_yield_events: RwLock<VecDeque<YieldEvent>>,
    pub(crate) active_remote_chat_peers: Mutex<BTreeMap<Uuid, NodeId>>,
    pub(crate) remote_compute_goal_owners: Mutex<BTreeMap<Uuid, NodeId>>,
    pub(crate) pending_approval_waiters: Mutex<
        BTreeMap<
            Uuid,
            tokio::sync::oneshot::Sender<symphony_core::permissions::PermissionApprovalStatus>,
        >,
    >,
    pub(crate) active_subagent_cancels: Mutex<BTreeMap<String, CancellationToken>>,
    pub(crate) sse_owned_goals: Mutex<BTreeSet<Uuid>>,
    pub(crate) recently_aborted_goals: Mutex<BTreeMap<Uuid, AbortedGoalRecord>>,
    pub(crate) cached_agent_transcripts: Mutex<BTreeMap<Uuid, CachedAgentTranscript>>,
    pub(crate) active_chat_streams: RwLock<BTreeMap<Uuid, ActiveChatStreamSnapshot>>,
    pub(crate) remote_active_automation_runs:
        RwLock<BTreeMap<NodeId, Vec<ActiveAutomationRunSnapshot>>>,
    pub(crate) live_chat_tx: tokio::sync::broadcast::Sender<MeshLiveChatEvent>,
    pub(crate) workspace_memory_tx: tokio::sync::broadcast::Sender<Uuid>,
    pub(crate) permissions_tx: tokio::sync::broadcast::Sender<Option<Uuid>>,
    pub(crate) notification_dismiss_tx: tokio::sync::broadcast::Sender<Vec<String>>,
    pub(crate) outbound_live_tx: tokio::sync::mpsc::UnboundedSender<MeshLiveChatEvent>,
    pub(crate) mcp_manager: symphony_skills::McpClientManager,
    pub(crate) orchestrator: OnceLock<OrchestratorEngine>,
    pub(crate) automation_delegate: OnceLock<Arc<dyn AutomationSyncDelegate>>,
    pub(crate) shutdown: CancellationToken,
}

impl MeshManager {
    /// Cancels an active background subagent by ID. Returns `true` if a running subagent was found.
    pub fn cancel_subagent(&self, subagent_id: &str) -> bool {
        if let Ok(cancels) = self.inner.active_subagent_cancels.lock() {
            if let Some(tok) = cancels.get(subagent_id) {
                tok.cancel();
                return true;
            }
        }
        false
    }
}

impl MeshInner {
    pub(crate) fn current_identity(&self) -> Result<NodeIdentity> {
        self.credentials
            .read()
            .map(|c| c.identity.clone())
            .map_err(|_| SymphonyError::Crypto("credentials lock poisoned".into()))
    }

    pub(crate) fn is_ca_issuer(&self) -> bool {
        self.credentials
            .read()
            .map(|c| c.root_ca.is_some())
            .unwrap_or(false)
    }

    pub(crate) fn secret_backend(&self) -> String {
        self.cred_store.active_backend_name().to_string()
    }

    pub(crate) fn bound_socket_addr(&self) -> SocketAddr {
        self.bound_addr
            .read()
            .map(|a| *a)
            .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], DEFAULT_MESH_PORT)))
    }

    pub(crate) fn get_cached_agent_transcript(
        &self,
        goal_id: Uuid,
        persisted_msg_count: usize,
        last_persisted_msg_id: Option<Uuid>,
        read_only: bool,
        include_media: bool,
    ) -> Option<Vec<symphony_inference::AgentChatMessage>> {
        if let Ok(mut guard) = self.cached_agent_transcripts.lock() {
            if let Some(entry) = guard.get_mut(&goal_id) {
                if entry.last_persisted_msg_count == persisted_msg_count
                    && entry.last_persisted_msg_id == last_persisted_msg_id
                    && entry.read_only == read_only
                    && entry.include_media == include_media
                    && !entry.messages.is_empty()
                {
                    entry.last_used_at = Instant::now();
                    return Some(entry.messages.clone());
                }
            }
        }

        // Fall back to SQLite-persisted canonical transcript (survives app restarts and RAM evictions).
        let persisted = self.runtime.store().get_goal_transcript(goal_id).ok()??;
        if persisted.last_persisted_msg_count != persisted_msg_count
            || persisted.last_persisted_msg_id != last_persisted_msg_id
            || persisted.read_only != read_only
            || persisted.include_media != include_media
        {
            return None;
        }
        let messages: Vec<symphony_inference::AgentChatMessage> =
            serde_json::from_str(&persisted.transcript_json).ok()?;
        if messages.is_empty() {
            return None;
        }

        if let Ok(mut guard) = self.cached_agent_transcripts.lock() {
            if !guard.contains_key(&goal_id) && guard.len() >= MAX_CACHED_AGENT_TRANSCRIPTS {
                if let Some(oldest_id) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.last_used_at)
                    .map(|(k, _)| *k)
                {
                    guard.remove(&oldest_id);
                }
            }
            guard.insert(
                goal_id,
                CachedAgentTranscript {
                    last_persisted_msg_count: persisted_msg_count,
                    last_persisted_msg_id,
                    read_only,
                    include_media,
                    last_used_at: Instant::now(),
                    messages: messages.clone(),
                },
            );
        }
        Some(messages)
    }

    pub(crate) fn put_cached_agent_transcript(
        &self,
        goal_id: Uuid,
        persisted_msg_count: usize,
        last_persisted_msg_id: Option<Uuid>,
        read_only: bool,
        include_media: bool,
        messages: Vec<symphony_inference::AgentChatMessage>,
    ) {
        if messages.is_empty() {
            return;
        }
        if let Ok(transcript_json) = serde_json::to_string(&messages) {
            let rec = symphony_core::domain::GoalTranscriptRecord {
                goal_id,
                last_persisted_msg_count: persisted_msg_count,
                last_persisted_msg_id,
                read_only,
                include_media,
                transcript_json,
                updated_at: Utc::now(),
            };
            let _ = self.runtime.store().upsert_goal_transcript(&rec);
        }
        if let Ok(mut guard) = self.cached_agent_transcripts.lock() {
            if !guard.contains_key(&goal_id) && guard.len() >= MAX_CACHED_AGENT_TRANSCRIPTS {
                if let Some(oldest_id) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.last_used_at)
                    .map(|(k, _)| *k)
                {
                    guard.remove(&oldest_id);
                }
            }
            guard.insert(
                goal_id,
                CachedAgentTranscript {
                    last_persisted_msg_count: persisted_msg_count,
                    last_persisted_msg_id,
                    read_only,
                    include_media,
                    last_used_at: Instant::now(),
                    messages,
                },
            );
        }
    }

    pub(crate) fn invalidate_cached_agent_transcript(&self, goal_id: Uuid) {
        if let Ok(mut guard) = self.cached_agent_transcripts.lock() {
            guard.remove(&goal_id);
        }
        let _ = self.runtime.store().delete_goal_transcript(goal_id);
    }

    pub(crate) fn mesh_port(&self) -> u16 {
        self.bound_socket_addr().port()
    }

    pub(crate) fn advertised_host_endpoint(&self) -> String {
        let bound = self.bound_socket_addr();
        let ip = if bound.ip().is_unspecified() {
            detect_primary_lan_ip()
        } else {
            bound.ip()
        };
        SocketAddr::new(ip, bound.port()).to_string()
    }

    pub(crate) fn issue_certificate_for_peer(
        &self,
        peer_id: &NodeId,
        extra_ips: &[std::net::IpAddr],
    ) -> Result<NodeIdentity> {
        let guard = self
            .credentials
            .read()
            .map_err(|_| SymphonyError::Crypto("credentials lock poisoned".into()))?;
        let root_ca = guard.root_ca.as_ref().ok_or_else(|| {
            SymphonyError::Pairing(
                "this node does not hold the Mesh Root CA private key; open 'Add Device' on the primary bootstrap host".into(),
            )
        })?;
        root_ca.issue_node_certificate(peer_id, extra_ips)
    }

    pub(crate) fn create_local_ca_pairing_ticket(
        &self,
        sync_scope: PeerSyncScope,
    ) -> Result<PairingTicketWithQr> {
        if !self.is_ca_issuer() {
            return Err(SymphonyError::Pairing(
                "local node is not a Mesh Root CA issuer".into(),
            ));
        }
        let identity = self.current_identity()?;
        let endpoint = self.advertised_host_endpoint();
        self.pairing_book
            .create_ticket(identity.mesh_fingerprint, endpoint, sync_scope)
    }

    pub(crate) fn list_shareable_local_blobs(&self) -> Vec<LanCachedModelBlob> {
        let Ok(cfg) = self.runtime.node_config() else {
            return Vec::new();
        };
        if !cfg.idle_policy.share_enabled
            || !cfg.capabilities.contains(&NodeCapability::LanModelCache)
        {
            return Vec::new();
        }
        let Ok(models) = self.runtime.store().list_installed_models() else {
            return Vec::new();
        };
        models
            .into_iter()
            .filter(|m| Path::new(&m.file_path).is_file())
            .map(|m| LanCachedModelBlob {
                sha256: m.sha256.to_ascii_lowercase(),
                model_id: m.model_id,
                display_name: m.display_name,
                size_bytes: m.size_bytes,
                quantization: m.quantization,
                param_billions: m.param_billions,
            })
            .collect()
    }

    pub(crate) fn lookup_shareable_local_blob(&self, sha256: &str) -> Option<LanCachedModelBlob> {
        let clean = sha256.trim().to_ascii_lowercase();
        self.list_shareable_local_blobs()
            .into_iter()
            .find(|b| b.sha256 == clean)
    }

    pub(crate) fn record_yield_event(&self, event: YieldEvent) {
        if let Ok(mut peers) = self.live_peers.write() {
            if let Some(entry) = peers.get_mut(&event.worker_node_id) {
                entry.manifest.state = NodeLifecycleState::ActiveUser;
                entry.last_seen_at = Utc::now();
            }
        }
        if let Ok(mut log) = self.recent_yield_events.write() {
            let duplicate = log
                .iter()
                .any(|e| e.lease_id == event.lease_id && e.lease_id != Uuid::nil());
            if !duplicate {
                if log.len() >= 32 {
                    log.pop_back();
                }
                log.push_front(event);
            }
        }
    }
}

struct MeshLanBlobBridge {
    inner: Arc<MeshInner>,
}

impl LanBlobSource for MeshLanBlobBridge {
    fn peers_having_sha256(&self, sha256: &str) -> Vec<String> {
        let clean = sha256.trim().to_ascii_lowercase();
        let Ok(guard) = self.inner.live_peers.read() else {
            return Vec::new();
        };
        guard
            .values()
            .filter(|p| {
                p.online
                    && p.manifest.compute.share_enabled
                    && p.manifest.has_capability(NodeCapability::LanModelCache)
                    && p.cached_models.iter().any(|m| m.sha256 == clean)
            })
            .map(|p| p.manifest.display_name.clone())
            .collect()
    }

    fn resolve_lan_candidates(&self, sha256: &str) -> Vec<LanBlobCandidate> {
        let clean = sha256.trim().to_ascii_lowercase();
        let Ok(identity) = self.inner.current_identity() else {
            return Vec::new();
        };
        let Ok(guard) = self.inner.live_peers.read() else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for peer in guard.values() {
            if !peer.online
                || !peer.manifest.compute.share_enabled
                || !peer.manifest.has_capability(NodeCapability::LanModelCache)
            {
                continue;
            }
            if !peer.cached_models.iter().any(|m| m.sha256 == clean) {
                continue;
            }
            if let Ok((client, base_url)) =
                build_mtls_http_client(&identity, Some(&peer.node_id), peer.endpoint)
            {
                out.push(LanBlobCandidate {
                    peer_node_id: peer.node_id.to_string(),
                    peer_display_name: peer.manifest.display_name.clone(),
                    blob_url: format!("{base_url}/mesh/v1/models/blobs/{clean}"),
                    mtls_client: client,
                });
            }
        }
        out
    }
}

/// High-level LAN Mesh coordinator (`symphony-mesh`) shared by `symphony-daemon` and `symphony-app`.
#[derive(Clone)]
pub struct MeshManager {
    pub(crate) inner: Arc<MeshInner>,
}

impl PeerDiscovery for MeshManager {
    fn local_node_id(&self) -> &NodeId {
        // Safe leak-free fallback via credentials is behind RwLock; for trait access, check mdns.
        // We delegate `discovered_peers` below.
        unreachable!("use MeshManager::discovered_peers or fleet_overview directly")
    }

    fn discovered_peers(&self) -> Result<Vec<DiscoveredPeer>> {
        let local_fp = self.mesh_fingerprint();
        let paired_ids: BTreeSet<NodeId> = self
            .inner
            .runtime
            .store()
            .list_peers()?
            .into_iter()
            .map(|p| p.node_id)
            .collect();
        let Ok(mdns_guard) = self.inner.mdns.read() else {
            return Ok(Vec::new());
        };
        Ok(mdns_guard.snapshot(|id, fp| paired_ids.contains(id) || fp == local_fp))
    }
}

impl MeshManager {
    /// Initializes credentials, starts the TLS 1.3 mesh listener + mDNS advertiser/browser,
    /// registers the LAN Peer Model Cache source on `runtime`, and starts periodic peer sync.
    pub async fn start(
        runtime: LocalInferenceRuntime,
        endpoint_cfg: MeshEndpointConfig,
        file_only_secrets: bool,
    ) -> Result<Self> {
        let node_cfg = runtime.node_config()?;
        let cred_store = if file_only_secrets {
            MeshCredentialStore::open_file_only(&runtime.paths().certs_dir)?
        } else {
            MeshCredentialStore::open(&runtime.paths().certs_dir)?
        };

        let lan_ip = detect_primary_lan_ip();
        let credentials = cred_store.load_or_bootstrap(&node_cfg.node_id, &[lan_ip])?;
        let initial_server_tls = credentials
            .identity
            .build_mesh_server_config_allowing_pairing()?;
        let server_tls_config = Arc::new(RwLock::new(initial_server_tls));

        // Seed `live_peers` (as initially offline) from SQLite `mesh_peers`.
        let mut seeded_peers = BTreeMap::new();
        if let Ok(saved) = runtime.store().list_peers() {
            for p in saved {
                if let (Some(ep_str), Some(manifest)) = (p.endpoint.as_deref(), p.last_manifest) {
                    if let Ok(sock) = ep_str.parse::<SocketAddr>() {
                        seeded_peers.insert(
                            p.node_id.clone(),
                            LivePeerEntry {
                                node_id: p.node_id,
                                cert_sha256: p.cert_sha256,
                                endpoint: sock,
                                platform: PlatformTarget::from_os_arch(manifest.os, manifest.arch),
                                is_ca_issuer: false,
                                manifest,
                                cached_models: Vec::new(),
                                shared_external_providers: Vec::new(),
                                online: false,
                                latency_ms: None,
                                last_seen_at: p.last_seen_at,
                                last_inbound_at: None,
                                last_subtask_completed_at: None,
                                outbound_probe_failing: false,
                                remote_sync_scope: PeerSyncScope::ComputeAndWorkspaces,
                            },
                        );
                    }
                }
            }
        }

        let initial_txt = build_local_txt_record(&credentials.identity);
        let placeholder_mdns =
            MdnsDiscoveryService::start(initial_txt.clone(), endpoint_cfg.bind_addr.port(), false);
        let shutdown = CancellationToken::new();

        let idle_engine = runtime.ensure_idle_engine();

        let mcp_manager = symphony_skills::McpClientManager::new();
        if let Ok(records) = runtime.store().list_mcp_servers() {
            for rec in records {
                if let Ok(transport) =
                    serde_json::from_str::<symphony_skills::McpTransport>(&rec.transport_json)
                {
                    mcp_manager.upsert_config(symphony_skills::McpServerConfig {
                        name: rec.name,
                        transport,
                        enabled: rec.enabled,
                    });
                }
            }
        }

        let (live_chat_tx, _) = tokio::sync::broadcast::channel::<MeshLiveChatEvent>(512);
        let (workspace_memory_tx, _) = tokio::sync::broadcast::channel::<Uuid>(128);
        let (permissions_tx, _) = tokio::sync::broadcast::channel::<Option<Uuid>>(128);
        let (notification_dismiss_tx, _) = tokio::sync::broadcast::channel::<Vec<String>>(128);
        let (outbound_live_tx, mut outbound_live_rx) =
            tokio::sync::mpsc::unbounded_channel::<MeshLiveChatEvent>();

        let inner = Arc::new(MeshInner {
            runtime: runtime.clone(),
            cred_store,
            credentials: RwLock::new(credentials),
            server_tls_config: server_tls_config.clone(),
            pairing_book: PairingSessionBook::new(),
            mdns: RwLock::new(placeholder_mdns),
            enable_mdns: endpoint_cfg.enable_mdns,
            background_suspended: AtomicBool::new(false),
            sync_wakeup: tokio::sync::Notify::new(),
            bound_addr: RwLock::new(endpoint_cfg.bind_addr),
            live_peers: RwLock::new(seeded_peers),
            recent_yield_events: RwLock::new(VecDeque::with_capacity(32)),
            active_remote_chat_peers: Mutex::new(BTreeMap::new()),
            remote_compute_goal_owners: Mutex::new(BTreeMap::new()),
            pending_approval_waiters: Mutex::new(BTreeMap::new()),
            active_subagent_cancels: Mutex::new(BTreeMap::new()),
            sse_owned_goals: Mutex::new(BTreeSet::new()),
            recently_aborted_goals: Mutex::new(BTreeMap::new()),
            cached_agent_transcripts: Mutex::new(BTreeMap::new()),
            active_chat_streams: RwLock::new(BTreeMap::new()),
            remote_active_automation_runs: RwLock::new(BTreeMap::new()),
            live_chat_tx,
            workspace_memory_tx,
            permissions_tx,
            notification_dismiss_tx,
            outbound_live_tx,
            mcp_manager,
            orchestrator: OnceLock::new(),
            automation_delegate: OnceLock::new(),
            shutdown: shutdown.clone(),
        });

        // Single coalescing live-event fanout worker: merges rapid token deltas over ~35ms windows
        // and delivers tool/lifecycle events strictly in-order per peer so every device's
        // Orchestrate view stays identically in sync without out-of-order TurnStarted/TurnFinished races.
        let fanout_inner = inner.clone();
        let fanout_stop = shutdown.clone();
        tokio::spawn(async move {
            let mut pending: Vec<MeshLiveChatEvent> = Vec::new();
            let mut dispatcher = LiveEventFanoutDispatcher::new();
            let mut flush_timer = tokio::time::interval(Duration::from_millis(35));
            flush_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                let mut flush_now = false;
                tokio::select! {
                    _ = fanout_stop.cancelled() => break,
                    maybe_evt = outbound_live_rx.recv() => {
                        let Some(evt) = maybe_evt else { break; };
                        let urgent = !matches!(evt, MeshLiveChatEvent::Delta { .. });
                        push_coalesced_live_event(&mut pending, evt);
                        if urgent || pending.len() >= 16 {
                            flush_now = true;
                        }
                    }
                    _ = flush_timer.tick(), if !pending.is_empty() => {
                        flush_now = true;
                    }
                }

                if flush_now && !pending.is_empty() {
                    let events = std::mem::take(&mut pending);
                    dispatcher.dispatch(&fanout_inner, events);
                }
            }
        });

        let bound_addr = spawn_mtls_mesh_server(
            endpoint_cfg.bind_addr,
            server_tls_config,
            inner.clone(),
            shutdown.clone(),
        )
        .await?;

        if let Ok(mut b) = inner.bound_addr.write() {
            *b = bound_addr;
        }
        if endpoint_cfg.enable_mdns {
            let live_mdns = MdnsDiscoveryService::start(initial_txt, bound_addr.port(), true);
            if let Ok(mut mg) = inner.mdns.write() {
                *mg = live_mdns;
            }
        }

        runtime
            .downloader()
            .set_lan_blob_source(Arc::new(MeshLanBlobBridge {
                inner: inner.clone(),
            }));

        let mgr = Self { inner };

        // Subscribe to `<500ms` local idle & preemption transitions so paired peers learn immediately
        // when a docked handheld joins `IDLE_ELIGIBLE`/`MODEL_WARM` or yields (`ACTIVE_USER`)!
        let mut idle_rx = idle_engine.subscribe();
        let idle_push_mgr = mgr.clone();
        let idle_stop = mgr.inner.shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = idle_stop.cancelled() => break,
                    evt = idle_rx.recv() => {
                        match evt {
                            Ok(IdleTransitionEvent::Preempted { event }) => {
                                idle_push_mgr.inner.record_yield_event(event.clone());
                                idle_push_mgr.broadcast_yield_event(&event).await;
                            }
                            Ok(IdleTransitionEvent::StateChanged { .. }) => {
                                let _ = idle_push_mgr.sync_peers_now().await;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });

        let sync_mgr = mgr.clone();
        let static_seed = endpoint_cfg.static_peers;
        let stop = mgr.inner.shutdown.clone();
        tokio::spawn(async move {
            if !sync_mgr.is_background_suspended() {
                let _ = sync_mgr.sync_peers_with_extra(&static_seed).await;
            }
            loop {
                if sync_mgr.is_background_suspended() {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = sync_mgr.inner.sync_wakeup.notified() => {
                            if !sync_mgr.is_background_suspended() {
                                let _ = sync_mgr.sync_peers_with_extra(&static_seed).await;
                            }
                        }
                    }
                    continue;
                }

                let wait_dur = if cfg!(target_os = "android") {
                    let has_active_streams = sync_mgr
                        .inner
                        .active_chat_streams
                        .read()
                        .map(|g| !g.is_empty())
                        .unwrap_or(false);
                    let is_computing =
                        sync_mgr.inner.runtime.idle_status().state == NodeLifecycleState::Computing;
                    if has_active_streams || is_computing {
                        Duration::from_secs(5)
                    } else {
                        Duration::from_secs(15)
                    }
                } else {
                    Duration::from_secs(4)
                };

                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = sync_mgr.inner.sync_wakeup.notified() => {
                        if !sync_mgr.is_background_suspended() {
                            let _ = sync_mgr.sync_peers_with_extra(&static_seed).await;
                        }
                    }
                    _ = tokio::time::sleep(wait_dur) => {
                        if !sync_mgr.is_background_suspended() {
                            let _ = sync_mgr.sync_peers_with_extra(&static_seed).await;
                        }
                    }
                }
            }
        });

        info!(
            node_id = %node_cfg.node_id,
            mesh_addr = %bound_addr,
            mesh_fingerprint = %mgr.mesh_fingerprint(),
            secret_backend = %mgr.secret_backend(),
            "Symphony mTLS 1.3 mesh runtime online"
        );

        Ok(mgr)
    }

    pub fn is_background_suspended(&self) -> bool {
        self.inner.background_suspended.load(Ordering::Acquire)
    }

    /// Suspends or resumes periodic peer-sync probes and mDNS multicast discovery.
    /// Used on Android when the app is backgrounded with Share Compute off so the Wi-Fi radio
    /// and CPU can sleep completely, then immediately re-syncs upon foreground resume.
    pub fn set_background_suspended(&self, suspended: bool) {
        let prev = self
            .inner
            .background_suspended
            .swap(suspended, Ordering::AcqRel);
        if prev == suspended {
            return;
        }
        if suspended {
            let prev_mdns = if let Ok(mut mdns_guard) = self.inner.mdns.write() {
                if let Ok(id) = self.inner.current_identity() {
                    let txt = build_local_txt_record(&id);
                    Some(std::mem::replace(
                        &mut *mdns_guard,
                        MdnsDiscoveryService::start(
                            txt,
                            self.inner.bound_socket_addr().port(),
                            false,
                        ),
                    ))
                } else {
                    mdns_guard.shutdown();
                    None
                }
            } else {
                None
            };
            if let Some(prev) = prev_mdns {
                prev.shutdown();
            }
            self.inner.sync_wakeup.notify_one();
            info!("Symphony mesh background sync & mDNS suspended for power saving");
        } else {
            if self.inner.enable_mdns {
                if let Ok(id) = self.inner.current_identity() {
                    let txt = build_local_txt_record(&id);
                    let live_mdns = MdnsDiscoveryService::start(
                        txt,
                        self.inner.bound_socket_addr().port(),
                        true,
                    );
                    let prev_mdns = self
                        .inner
                        .mdns
                        .write()
                        .ok()
                        .map(|mut mdns_guard| std::mem::replace(&mut *mdns_guard, live_mdns));
                    if let Some(prev) = prev_mdns {
                        prev.shutdown();
                    }
                }
            }
            self.inner.sync_wakeup.notify_one();
            info!("Symphony mesh background sync & mDNS resumed");
        }
    }

    pub fn runtime(&self) -> &LocalInferenceRuntime {
        &self.inner.runtime
    }

    pub fn mcp_manager(&self) -> &symphony_skills::McpClientManager {
        &self.inner.mcp_manager
    }

    /// Subscribes to live chat stream events across all goals (both locally initiated and synced
    /// in real time from paired mesh devices).
    pub fn subscribe_live_chat_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<MeshLiveChatEvent> {
        self.inner.live_chat_tx.subscribe()
    }

    pub fn subscribe_workspace_memory_events(&self) -> tokio::sync::broadcast::Receiver<Uuid> {
        self.inner.workspace_memory_tx.subscribe()
    }

    pub fn subscribe_permission_events(&self) -> tokio::sync::broadcast::Receiver<Option<Uuid>> {
        self.inner.permissions_tx.subscribe()
    }

    /// Subscribes to cross-device OS notification withdrawal keys received from paired peers.
    pub fn subscribe_notification_dismiss_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<Vec<String>> {
        self.inner.notification_dismiss_tx.subscribe()
    }

    /// Returns snapshots of all currently active/streaming chat turns across the mesh so a device
    /// opening Orchestrate mid-turn immediately renders the exact live text and running tool state.
    pub fn list_active_chat_streams(&self) -> Vec<ActiveChatStreamSnapshot> {
        self.inner.list_active_chat_streams()
    }

    pub fn bound_addr(&self) -> SocketAddr {
        self.inner.bound_socket_addr()
    }

    pub fn mesh_port(&self) -> u16 {
        self.inner.mesh_port()
    }

    pub fn mesh_fingerprint(&self) -> String {
        self.inner
            .current_identity()
            .map(|i| i.mesh_fingerprint)
            .unwrap_or_default()
    }

    pub fn secret_backend(&self) -> String {
        self.inner.secret_backend()
    }

    pub fn is_ca_issuer(&self) -> bool {
        self.inner.is_ca_issuer()
    }

    pub fn inject_discovered_peer(&self, txt: MdnsTxtRecord, addresses: Vec<SocketAddr>) {
        if let Ok(guard) = self.inner.mdns.read() {
            guard.inject_discovered_peer(txt, addresses);
        }
    }

    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
        self.inner.runtime.shutdown_idle_engine();
        if let Ok(guard) = self.inner.mdns.read() {
            guard.shutdown();
        }
    }
}
