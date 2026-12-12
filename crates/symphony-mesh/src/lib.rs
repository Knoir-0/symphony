//! `symphony-mesh` — mDNS `_symphony._tcp.local` discovery, QR/PIN pairing ceremony,
//! mutual TLS 1.3 HTTP/2 + WebSocket peer transport, remote chat routing, and LAN Peer Model Cache (Phase 2).

pub mod agent_chat;
pub mod discovery;
pub mod orchestrator_bridge;
pub mod pairing;
pub mod transport;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use rustls::pki_types::ServerName;
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use symphony_core::crypto::{
    build_pairing_tls_client_config, sha256_hex, verify_signed_manifest, MeshCredentialStore,
    MeshCredentials, NodeIdentity, PairingTicket,
};
use symphony_core::domain::{
    CapabilityManifest, ComputeTelemetry, ConductorWeights, CpuArch, Goal, GoalDetailBundle,
    IdlePolicyConfig, MessageRole, NodeCapability, NodeId, NodeLifecycleState, OsFamily,
    PlatformTarget, RegisteredWorkspace,
};
use symphony_core::protocol::{
    MdnsTxtRecord, SignedCapabilityManifest, YieldEvent, DEFAULT_MESH_PORT, MDNS_SERVICE_TYPE,
};
use symphony_core::store::PairedPeerRecord;
use symphony_core::{Result, SymphonyError};
use symphony_idle::{IdleRuntimeStatus, IdleTransitionEvent};
use symphony_inference::{
    build_chat_title_messages, is_default_chat_title, sanitize_chat_title, ChatMessageInput,
    ChatTurnResponse, LanBlobCandidate, LanBlobSource, LocalInferenceRuntime, SupervisorState,
    DEFAULT_SYSTEM_PROMPT,
};
use symphony_exec::inspect_git_repository;
use symphony_orchestrator::{
    elect_conductor, rank_idle_workers, ActiveDelegationView, ElectionCandidate,
    OrchestratorEngine, RequestGoalRevision, SubmitCodingGoalRequest,
};
use tokio::net::{lookup_host, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

pub use agent_chat::SendChatTurnRequest;
pub use discovery::{detect_primary_lan_ip, MdnsDiscoveryService};
pub use pairing::{
    render_pairing_qr_svg, JoinAuthMethod, JoinMeshRequest, PairJoinRequest, PairJoinResponse,
    PairingSessionBook, PairingTicketWithQr,
};
pub use orchestrator_bridge::{RemoteExecRpcRequest, RemoteExecRpcResponse};
pub use transport::{
    build_mtls_http_client, build_pairing_http_client, probe_mtls_websocket_roundtrip,
    spawn_mtls_mesh_server, ActiveChatStreamSnapshot, AuthenticatedPeer, BundleSyncAck,
    ChatSyncDigest, LanCachedModelBlob, MeshLiveChatEvent, NodeAnnouncementBundle,
    QueuedGoalsRunResponse, RemoteAbortRequest, RemoteAbortResponse, RemoteAgentChatRequest,
    RemoteAgentChatSseEvent, RemoteChatDonePayload, RemoteChatRequest, RemoteChatSseEvent,
    RemoteLiveChatEventsBatch, RemoteSubtaskRequest, RemoteSubtaskSseEvent, YieldAckResponse,
};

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
    pub(crate) online: bool,
    pub(crate) latency_ms: Option<u32>,
    pub(crate) last_seen_at: DateTime<Utc>,
    pub(crate) last_inbound_at: Option<DateTime<Utc>>,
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

pub struct MeshInner {
    pub(crate) runtime: LocalInferenceRuntime,
    cred_store: MeshCredentialStore,
    credentials: RwLock<MeshCredentials>,
    server_tls_config: Arc<RwLock<Arc<ServerConfig>>>,
    pub(crate) pairing_book: PairingSessionBook,
    mdns: RwLock<MdnsDiscoveryService>,
    bound_addr: RwLock<SocketAddr>,
    pub(crate) live_peers: RwLock<BTreeMap<NodeId, LivePeerEntry>>,
    recent_yield_events: RwLock<VecDeque<YieldEvent>>,
    pub(crate) active_remote_chat_peers: Mutex<BTreeMap<Uuid, NodeId>>,
    pub(crate) sse_owned_goals: Mutex<BTreeSet<Uuid>>,
    active_chat_streams: RwLock<BTreeMap<Uuid, ActiveChatStreamSnapshot>>,
    live_chat_tx: tokio::sync::broadcast::Sender<MeshLiveChatEvent>,
    outbound_live_tx: tokio::sync::mpsc::UnboundedSender<MeshLiveChatEvent>,
    mcp_manager: symphony_skills::McpClientManager,
    orchestrator: OnceLock<OrchestratorEngine>,
    shutdown: CancellationToken,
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

    pub(crate) fn create_local_ca_pairing_ticket(&self) -> Result<PairingTicketWithQr> {
        if !self.is_ca_issuer() {
            return Err(SymphonyError::Pairing(
                "local node is not a Mesh Root CA issuer".into(),
            ));
        }
        let identity = self.current_identity()?;
        let endpoint = self.advertised_host_endpoint();
        self.pairing_book
            .create_ticket(identity.mesh_fingerprint, endpoint)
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
            let duplicate = log.iter().any(|e| e.lease_id == event.lease_id && e.lease_id != Uuid::nil());
            if !duplicate {
                if log.len() >= 32 {
                    log.pop_back();
                }
                log.push_front(event);
            }
        }
    }

    pub(crate) async fn build_local_capability_manifest(&self) -> Result<CapabilityManifest> {
        let cfg = self.runtime.node_config()?;
        let hw = self.runtime.hardware_profile();
        let sup = self.runtime.supervisor().status().await;
        let installed = self.runtime.store().list_installed_models()?;
        let has_llama_bin = self.runtime.resolve_llama_binary().is_some();
        let idle = self.runtime.idle_status();

        let (loaded_model, param_billions, context_length, bench_tok_per_sec) =
            if sup.state == SupervisorState::Ready && sup.loaded_model_id.is_some() {
                let id = sup.loaded_model_id.clone().unwrap_or_default();
                let found = installed.iter().find(|m| m.model_id == id);
                let params = found.map(|m| m.param_billions).unwrap_or(7);
                let ctx = sup
                    .context_length
                    .or_else(|| found.map(|m| m.recommended_context))
                    .unwrap_or(16_384);
                let tps = sup
                    .last_tok_per_sec
                    .or_else(|| found.and_then(|m| m.bench_tok_per_sec))
                    .unwrap_or(24.0);
                (Some(id), params, ctx, tps)
            } else if has_llama_bin && !installed.is_empty() {
                let chosen = cfg
                    .preferred_model_id
                    .as_ref()
                    .and_then(|pid| installed.iter().find(|m| &m.model_id == pid))
                    .or_else(|| installed.first())
                    .expect("non-empty installed models");
                (
                    Some(chosen.model_id.clone()),
                    chosen.param_billions,
                    chosen.recommended_context,
                    chosen.bench_tok_per_sec.unwrap_or(18.0),
                )
            } else {
                (None, 0, 0, 0.0)
            };

        let effective_idle_state = if cfg.idle_policy.share_while_active
            && idle.idle_eligible_now
            && idle.state == NodeLifecycleState::ActiveUser
        {
            NodeLifecycleState::IdleEligible
        } else {
            idle.state
        };

        let state = if !cfg.idle_policy.share_enabled {
            NodeLifecycleState::ActiveUser
        } else if effective_idle_state == NodeLifecycleState::IdleEligible
            && sup.state == SupervisorState::Ready
        {
            NodeLifecycleState::ModelWarm
        } else {
            effective_idle_state
        };

        let (supports_vision, supports_audio) = if sup.state == SupervisorState::Ready {
            (sup.supports_vision, sup.supports_audio)
        } else {
            let installed = self.runtime.store().list_installed_models().unwrap_or_default();
            let vision = installed.iter().any(|m| {
                m.supports_vision
                    && m.mmproj_path
                        .as_deref()
                        .is_some_and(|p| std::path::Path::new(p).is_file())
            });
            let audio = installed.iter().any(|m| {
                m.supports_audio
                    && m.mmproj_path
                        .as_deref()
                        .is_some_and(|p| std::path::Path::new(p).is_file())
            });
            (vision, audio)
        };

        Ok(CapabilityManifest {
            node_id: cfg.node_id,
            display_name: cfg.display_name,
            os: OsFamily::current(),
            arch: CpuArch::current(),
            state,
            power: idle.snapshot.power,
            compute: ComputeTelemetry {
                share_enabled: cfg.idle_policy.share_enabled,
                loaded_model,
                param_billions,
                context_length,
                bench_tok_per_sec,
                free_mem_mb: idle.snapshot.free_mem_mb.unwrap_or(hw.usable_mem_mb),
                supports_vision,
                supports_audio,
            },
            capabilities: cfg.capabilities,
        })
    }

    pub(crate) fn ensure_orchestrator(self: &Arc<Self>) -> OrchestratorEngine {
        self.orchestrator
            .get_or_init(|| {
                let inf_port = Arc::new(orchestrator_bridge::MeshOrchestratorInferenceAdapter {
                    inner: self.clone(),
                });
                let exec_port = Arc::new(orchestrator_bridge::MeshWorkspaceExecAdapter {
                    inner: self.clone(),
                });
                let global_skills =
                    symphony_skills::default_global_skills_dir(&self.runtime.paths().data_dir);
                OrchestratorEngine::new(self.runtime.store().clone(), inf_port, exec_port)
                    .with_global_skills_dir(global_skills)
                    .with_mcp_manager(self.mcp_manager.clone())
            })
            .clone()
    }

    pub(crate) fn list_local_owned_workspaces(&self) -> Vec<RegisteredWorkspace> {
        let Ok(cfg) = self.runtime.node_config() else {
            return Vec::new();
        };
        let Ok(all) = self.runtime.store().list_workspaces() else {
            return Vec::new();
        };
        all.into_iter()
            .filter(|ws| {
                ws.owner_node_id.is_none() || ws.owner_node_id.as_ref() == Some(&cfg.node_id)
            })
            .map(|mut ws| {
                if ws.owner_node_id.is_none() {
                    ws.owner_node_id = Some(cfg.node_id.clone());
                    ws.owner_display_name = Some(cfg.display_name.clone());
                }
                ws
            })
            .collect()
    }

    pub(crate) fn build_local_chat_digests(&self) -> Vec<ChatSyncDigest> {
        self.runtime
            .store()
            .list_chat_digests()
            .unwrap_or_default()
            .into_iter()
            .map(|(goal_id, updated_at, message_count)| ChatSyncDigest {
                goal_id,
                updated_at,
                message_count,
            })
            .collect()
    }

    pub(crate) async fn broadcast_goal_bundle(&self, goal_id: Uuid) {
        let Ok(Some(bundle)) = self.runtime.store().get_goal_bundle(goal_id) else {
            return;
        };
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers: Vec<(NodeId, SocketAddr)> = self
            .live_peers
            .read()
            .map(|g| {
                g.values()
                    .filter(|p| p.online)
                    .map(|p| (p.node_id.clone(), p.endpoint))
                    .collect()
            })
            .unwrap_or_default();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/goals/sync-bundle"))
                        .timeout(Duration::from_secs(4))
                        .json(&bundle)
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn broadcast_goal_deleted(&self, goal_id: Uuid) {
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers: Vec<(NodeId, SocketAddr)> = self
            .live_peers
            .read()
            .map(|g| {
                g.values()
                    .filter(|p| p.online)
                    .map(|p| (p.node_id.clone(), p.endpoint))
                    .collect()
            })
            .unwrap_or_default();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .delete(format!("{base_url}/mesh/v1/goals/{goal_id}"))
                        .timeout(Duration::from_secs(4))
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn reconcile_peer_chats(
        &self,
        peer_id: NodeId,
        endpoint: SocketAddr,
        remote_digests: Vec<ChatSyncDigest>,
        remote_deleted_goal_ids: Vec<Uuid>,
    ) {
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&peer_id), endpoint)
        else {
            return;
        };

        let remote_deleted_set: BTreeSet<Uuid> = remote_deleted_goal_ids.into_iter().collect();
        for deleted_id in &remote_deleted_set {
            let _ = self.runtime.store().delete_goal(*deleted_id);
        }

        let local_deleted_set: BTreeSet<Uuid> = self
            .runtime
            .store()
            .list_deleted_goal_ids()
            .unwrap_or_default()
            .into_iter()
            .collect();

        let local_map: BTreeMap<Uuid, (DateTime<Utc>, usize)> = self
            .runtime
            .store()
            .list_chat_digests()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, ts, cnt)| (id, (ts, cnt)))
            .collect();

        let mut remote_map: BTreeMap<Uuid, (DateTime<Utc>, usize)> = BTreeMap::new();
        for d in remote_digests {
            if local_deleted_set.contains(&d.goal_id) {
                let _ = client
                    .delete(format!("{base_url}/mesh/v1/goals/{}", d.goal_id))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await;
                continue;
            }
            remote_map.insert(d.goal_id, (d.updated_at, d.message_count));
            let need_pull = match local_map.get(&d.goal_id) {
                None => true,
                Some((local_ts, local_cnt)) => {
                    d.message_count > *local_cnt || d.updated_at > *local_ts
                }
            };
            if need_pull
                && !self
                    .orchestrator
                    .get()
                    .is_some_and(|orch| orch.is_goal_running(d.goal_id))
            {
                if let Ok(resp) = client
                    .get(format!("{base_url}/mesh/v1/goals/{}", d.goal_id))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(bundle) = resp.json::<GoalDetailBundle>().await {
                            let _ = self.runtime.store().sync_goal_bundle(&bundle);
                        }
                    }
                }
            }
        }

        for (goal_id, (local_ts, local_cnt)) in local_map {
            if remote_deleted_set.contains(&goal_id) || local_deleted_set.contains(&goal_id) {
                continue;
            }
            let need_push = match remote_map.get(&goal_id) {
                None => true,
                Some((remote_ts, remote_cnt)) => {
                    local_cnt > *remote_cnt || local_ts > *remote_ts
                }
            };
            if need_push {
                if let Ok(Some(bundle)) = self.runtime.store().get_goal_bundle(goal_id) {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/goals/sync-bundle"))
                        .timeout(Duration::from_secs(4))
                        .json(&bundle)
                        .send()
                        .await;
                }
            }
        }
    }

    pub(crate) fn list_active_chat_streams(&self) -> Vec<ActiveChatStreamSnapshot> {
        self.active_chat_streams
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Records `evt` in the local in-memory active chat stream table, publishes it to all local
    /// subscribers (`live_chat_tx`), and optionally fans it out to all online paired peers over mTLS.
    pub(crate) fn publish_live_chat_event(&self, evt: MeshLiveChatEvent, fanout_to_peers: bool) {
        let goal_id = evt.goal_id();
        if let Ok(mut map) = self.active_chat_streams.write() {
            match &evt {
                MeshLiveChatEvent::TurnStarted { origin_node_id, .. } => {
                    map.insert(
                        goal_id,
                        ActiveChatStreamSnapshot {
                            goal_id,
                            origin_node_id: origin_node_id.clone(),
                            started_at: Utc::now(),
                            events: Vec::new(),
                        },
                    );
                }
                MeshLiveChatEvent::TurnFinished { .. } => {
                    map.remove(&goal_id);
                }
                MeshLiveChatEvent::TitleUpdated { .. } | MeshLiveChatEvent::BundleSynced { .. } => {
                    // Metadata / sync notifications do not create or mutate active stream blocks.
                }
                MeshLiveChatEvent::Delta { delta, .. } => {
                    if let Some(entry) = map.get_mut(&goal_id) {
                        if let Some(MeshLiveChatEvent::Delta {
                            delta: ref mut prev,
                            ..
                        }) = entry.events.last_mut()
                        {
                            prev.push_str(delta);
                        } else {
                            entry.events.push(evt.clone());
                        }
                    }
                }
                _ => {
                    if let Some(entry) = map.get_mut(&goal_id) {
                        entry.events.push(evt.clone());
                    }
                }
            }
        }

        let _ = self.live_chat_tx.send(evt.clone());
        if fanout_to_peers {
            let _ = self.outbound_live_tx.send(evt);
        }
    }

    pub(crate) fn ingest_remote_live_chat_events(&self, batch: RemoteLiveChatEventsBatch) {
        for bundle in batch.bundles {
            let gid = bundle.goal.id;
            if self.runtime.store().sync_goal_bundle(&bundle).is_ok() {
                self.publish_live_chat_event(MeshLiveChatEvent::BundleSynced { goal_id: gid }, false);
            }
        }
        for evt in batch.events {
            let gid = evt.goal_id();
            // Avoid duplicating events for a goal we are already receiving directly via `/mesh/v1/chat/agent` SSE.
            let owned_by_direct_sse = self
                .sse_owned_goals
                .lock()
                .ok()
                .is_some_and(|g| g.contains(&gid));
            if owned_by_direct_sse
                && !matches!(
                    evt,
                    MeshLiveChatEvent::TitleUpdated { .. } | MeshLiveChatEvent::BundleSynced { .. }
                )
            {
                continue;
            }
            self.publish_live_chat_event(evt, false);
        }
    }

    pub(crate) fn reconcile_peer_live_streams(
        &self,
        peer_id: &NodeId,
        remote_streams: Vec<ActiveChatStreamSnapshot>,
    ) {
        let remote_ids: BTreeSet<Uuid> = remote_streams.iter().map(|s| s.goal_id).collect();
        let mut stale_finished: Vec<Uuid> = Vec::new();
        if let Ok(mut map) = self.active_chat_streams.write() {
            let sse_owned = self.sse_owned_goals.lock().ok();
            map.retain(|gid, snap| {
                if snap.origin_node_id == peer_id.as_str() && !remote_ids.contains(gid) {
                    let is_sse = sse_owned.as_ref().is_some_and(|g| g.contains(gid));
                    if !is_sse {
                        stale_finished.push(*gid);
                        return false;
                    }
                }
                true
            });
        }
        for gid in stale_finished {
            let _ = self.live_chat_tx.send(MeshLiveChatEvent::TurnFinished {
                goal_id: gid,
                error: None,
            });
        }

        for snap in remote_streams {
            let gid = snap.goal_id;
            let owned_by_direct_sse = self
                .sse_owned_goals
                .lock()
                .ok()
                .is_some_and(|g| g.contains(&gid));
            if owned_by_direct_sse {
                continue;
            }
            let already_tracked = self
                .active_chat_streams
                .read()
                .ok()
                .is_some_and(|g| g.contains_key(&gid));
            if already_tracked {
                continue;
            }
            if let Ok(mut map) = self.active_chat_streams.write() {
                map.insert(gid, snap.clone());
            }
            let _ = self.live_chat_tx.send(MeshLiveChatEvent::TurnStarted {
                goal_id: gid,
                origin_node_id: snap.origin_node_id,
            });
            for ev in snap.events {
                let _ = self.live_chat_tx.send(ev);
            }
        }
    }

    pub(crate) async fn build_local_announcement(&self) -> Result<NodeAnnouncementBundle> {
        let cfg = self.runtime.node_config()?;
        let manifest = self.build_local_capability_manifest().await?;
        let signed_manifest = {
            let guard = self
                .credentials
                .read()
                .map_err(|_| SymphonyError::Crypto("credentials lock poisoned".into()))?;
            guard.manifest_signer.sign_manifest(manifest)?
        };
        let deleted_goal_ids = self
            .runtime
            .store()
            .list_deleted_goal_ids()
            .unwrap_or_default();
        Ok(NodeAnnouncementBundle {
            signed_manifest,
            platform: cfg.platform,
            mesh_port: self.mesh_port(),
            is_ca_issuer: self.is_ca_issuer(),
            cached_models: self.list_shareable_local_blobs(),
            workspaces: self.list_local_owned_workspaces(),
            chat_digests: self.build_local_chat_digests(),
            deleted_goal_ids,
            active_chat_streams: self.list_active_chat_streams(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_authenticated_peer(
        &self,
        peer_id: &NodeId,
        cert_sha256: &str,
        endpoint: SocketAddr,
        signed_manifest: SignedCapabilityManifest,
        platform: PlatformTarget,
        is_ca_issuer: bool,
        cached_models: Vec<LanCachedModelBlob>,
        peer_workspaces: Vec<RegisteredWorkspace>,
        reconcile_workspaces: bool,
        latency_ms: Option<u32>,
    ) -> Result<()> {
        let now = Utc::now();
        let manifest = signed_manifest.manifest;
        let record = PairedPeerRecord {
            node_id: peer_id.clone(),
            display_name: manifest.display_name.clone(),
            cert_sha256: cert_sha256.to_string(),
            endpoint: Some(endpoint.to_string()),
            last_manifest: Some(manifest.clone()),
            last_seen_at: now,
        };
        self.runtime.store().upsert_peer(&record)?;

        // Always sync projects from connected orchestrating peers across the network
        // (including mobile devices receiving projects created on desktops/laptops).
        let local_node_id = self.runtime.node_config().ok().map(|cfg| cfg.node_id);
        let mut peer_owned_ids = Vec::new();
        for mut ws in peer_workspaces {
            if ws.owner_node_id.is_none() {
                ws.owner_node_id = Some(peer_id.clone());
            }
            if ws.owner_display_name.is_none() {
                ws.owner_display_name = Some(manifest.display_name.clone());
            }
            // Never let a remote peer overwrite or resurrect a locally owned project.
            if local_node_id.as_ref().is_some() && ws.owner_node_id == local_node_id {
                continue;
            }
            if ws.owner_node_id.as_ref() == Some(peer_id) {
                peer_owned_ids.push(ws.id);
            }
            if let Err(err) = self.runtime.store().upsert_workspace_record(&ws) {
                warn!(
                    peer_id = %peer_id,
                    workspace_id = %ws.id,
                    error = %err,
                    "failed upserting synced peer workspace"
                );
            }
        }
        if reconcile_workspaces {
            if let Err(err) = self
                .runtime
                .store()
                .prune_peer_workspaces(peer_id, &peer_owned_ids)
            {
                warn!(
                    peer_id = %peer_id,
                    error = %err,
                    "failed pruning removed peer workspaces"
                );
            }
        }

        if let Ok(mut guard) = self.live_peers.write() {
            let prev_latency = guard.get(peer_id).and_then(|p| p.latency_ms);
            let prev_inbound = guard.get(peer_id).and_then(|p| p.last_inbound_at);
            let prev_models = guard
                .get(peer_id)
                .map(|p| p.cached_models.clone())
                .unwrap_or_default();
            guard.insert(
                peer_id.clone(),
                LivePeerEntry {
                    node_id: peer_id.clone(),
                    cert_sha256: cert_sha256.to_string(),
                    endpoint,
                    platform,
                    is_ca_issuer,
                    manifest,
                    cached_models: if cached_models.is_empty() {
                        prev_models
                    } else {
                        cached_models
                    },
                    online: true,
                    latency_ms: latency_ms.or(prev_latency),
                    last_seen_at: now,
                    last_inbound_at: prev_inbound,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn mark_peer_inbound_seen(&self, peer_id: &NodeId) {
        if let Ok(mut guard) = self.live_peers.write() {
            if let Some(entry) = guard.get_mut(peer_id) {
                let now = Utc::now();
                entry.online = true;
                entry.last_seen_at = now;
                entry.last_inbound_at = Some(now);
            }
        }
    }

    pub(crate) fn update_peer_manifest_only(
        &self,
        peer_id: &NodeId,
        cert_sha256: &str,
        signed_manifest: SignedCapabilityManifest,
    ) -> Result<()> {
        let now = Utc::now();
        let manifest = signed_manifest.manifest;
        let existing_ep = self
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(peer_id).map(|p| p.endpoint));

        let record = PairedPeerRecord {
            node_id: peer_id.clone(),
            display_name: manifest.display_name.clone(),
            cert_sha256: cert_sha256.to_string(),
            endpoint: existing_ep.map(|e| e.to_string()),
            last_manifest: Some(manifest.clone()),
            last_seen_at: now,
        };
        self.runtime.store().upsert_peer(&record)?;

        if let Ok(mut guard) = self.live_peers.write() {
            if let Some(entry) = guard.get_mut(peer_id) {
                entry.manifest = manifest;
                entry.online = true;
                entry.last_seen_at = now;
                entry.last_inbound_at = Some(now);
            }
        }
        Ok(())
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
    inner: Arc<MeshInner>,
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
                                platform: PlatformTarget::from_os_arch(
                                    manifest.os,
                                    manifest.arch,
                                ),
                                is_ca_issuer: false,
                                manifest,
                                cached_models: Vec::new(),
                                online: false,
                                latency_ms: None,
                                last_seen_at: p.last_seen_at,
                                last_inbound_at: None,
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
        let (outbound_live_tx, mut outbound_live_rx) =
            tokio::sync::mpsc::unbounded_channel::<MeshLiveChatEvent>();

        let inner = Arc::new(MeshInner {
            runtime: runtime.clone(),
            cred_store,
            credentials: RwLock::new(credentials),
            server_tls_config: server_tls_config.clone(),
            pairing_book: PairingSessionBook::new(),
            mdns: RwLock::new(placeholder_mdns),
            bound_addr: RwLock::new(endpoint_cfg.bind_addr),
            live_peers: RwLock::new(seeded_peers),
            recent_yield_events: RwLock::new(VecDeque::with_capacity(32)),
            active_remote_chat_peers: Mutex::new(BTreeMap::new()),
            sse_owned_goals: Mutex::new(BTreeSet::new()),
            active_chat_streams: RwLock::new(BTreeMap::new()),
            live_chat_tx,
            outbound_live_tx,
            mcp_manager,
            orchestrator: OnceLock::new(),
            shutdown: shutdown.clone(),
        });

        // Single coalescing live-event fanout worker: merges rapid token deltas over ~35ms windows
        // and immediately flushes tool/lifecycle events to all online paired peers so every device's
        // Orchestrate view stays identically in sync in real time.
        let fanout_inner = inner.clone();
        let fanout_stop = shutdown.clone();
        tokio::spawn(async move {
            let mut pending: Vec<MeshLiveChatEvent> = Vec::new();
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
                    fanout_live_events_to_peers(&fanout_inner, events).await;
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
            let _ = sync_mgr.sync_peers_with_extra(&static_seed).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(4));
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = ticker.tick() => {
                        let _ = sync_mgr.sync_peers_with_extra(&static_seed).await;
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

    pub fn runtime(&self) -> &LocalInferenceRuntime {
        &self.inner.runtime
    }

    pub fn mcp_manager(&self) -> &symphony_skills::McpClientManager {
        &self.inner.mcp_manager
    }

    /// Subscribes to live chat stream events across all goals (both locally initiated and synced
    /// in real time from paired mesh devices).
    pub fn subscribe_live_chat_events(&self) -> tokio::sync::broadcast::Receiver<MeshLiveChatEvent> {
        self.inner.live_chat_tx.subscribe()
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

    async fn broadcast_yield_event(&self, event: &YieldEvent) {
        let Ok(identity) = self.inner.current_identity() else {
            return;
        };
        let peers: Vec<(NodeId, SocketAddr)> = self
            .inner
            .live_peers
            .read()
            .map(|g| {
                g.values()
                    .filter(|p| p.online)
                    .map(|p| (p.node_id.clone(), p.endpoint))
                    .collect()
            })
            .unwrap_or_default();

        for (pid, addr) in peers {
            if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr) {
                let _ = client
                    .post(format!("{base_url}/mesh/v1/yield"))
                    .timeout(Duration::from_millis(450))
                    .json(event)
                    .send()
                    .await;
            }
        }
    }

    /// Generates a 2-minute QR + 6-digit PIN pairing ticket on this node (if CA issuer),
    /// or delegates over mTLS 1.3 to an online CA-issuer peer on the mesh.
    pub async fn generate_pairing_ticket(&self) -> Result<PairingTicketWithQr> {
        if self.inner.is_ca_issuer() {
            return self.inner.create_local_ca_pairing_ticket();
        }

        let ca_peer = {
            let guard = self
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Pairing("peer table lock poisoned".into()))?;
            guard
                .values()
                .find(|p| p.online && p.is_ca_issuer)
                .cloned()
        };

        if let Some(peer) = ca_peer {
            let identity = self.inner.current_identity()?;
            let (client, base_url) =
                build_mtls_http_client(&identity, Some(&peer.node_id), peer.endpoint)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/pair/delegate-ticket"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            if resp.status().is_success() {
                return resp
                    .json::<PairingTicketWithQr>()
                    .await
                    .map_err(|e| SymphonyError::Pairing(format!("invalid delegated ticket: {e}")));
            }
        }

        Err(SymphonyError::Pairing(
            "This node joined an existing mesh and the Mesh Root CA host is currently offline. Open 'Add Device' on the primary bootstrap host.".into(),
        ))
    }

    /// Executes the Zero-Trust QR or 6-digit PIN pairing ceremony over TLS 1.3 (`POST /mesh/v1/pair/join`),
    /// adopts the issued certificate, hot-reloads mTLS configs, and syncs capabilities & LAN model cache.
    pub async fn join_mesh(&self, req: JoinMeshRequest) -> Result<PairedPeerStatusView> {
        let local_cfg = self.inner.runtime.node_config()?;
        let local_bundle = self.inner.build_local_announcement().await?;

        let (target_addr, expected_fp, auth) = match req {
            JoinMeshRequest::QrUri { qr_uri } => {
                let ticket = PairingTicket::from_qr_uri(&qr_uri)?;
                if ticket.is_expired(Utc::now()) {
                    return Err(SymphonyError::Pairing("QR pairing ticket has expired".into()));
                }
                let addr = resolve_endpoint_addr(&ticket.host_endpoint).await?;
                let proof_hex = ticket.compute_join_proof(&local_cfg.node_id, &ticket.pin_code);
                (
                    addr,
                    Some(ticket.mesh_fingerprint),
                    JoinAuthMethod::QrProof { proof_hex },
                )
            }
            JoinMeshRequest::EndpointPin {
                endpoint,
                pin_code,
                expected_mesh_fingerprint,
            } => {
                let clean_pin = pin_code.trim().to_string();
                if clean_pin.len() != 6 || !clean_pin.chars().all(|c| c.is_ascii_digit()) {
                    return Err(SymphonyError::Pairing(
                        "pairing PIN must be a 6-digit number".into(),
                    ));
                }
                let addr = resolve_endpoint_addr(&endpoint).await?;
                let discovered_fp = expected_mesh_fingerprint
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.find_mdns_fingerprint_for_addr(addr));

                let pinned_fp = match discovered_fp {
                    Some(fp) => fp,
                    None => probe_issuer_mesh_fingerprint(addr).await?,
                };

                let pin_proof_hex =
                    PairingTicket::compute_pin_proof(&pinned_fp, &local_cfg.node_id, &clean_pin);
                (
                    addr,
                    Some(pinned_fp),
                    JoinAuthMethod::PinProof { pin_proof_hex },
                )
            }
        };

        let (pairing_client, base_url) = build_pairing_http_client(expected_fp, target_addr)?;
        let join_payload = PairJoinRequest {
            joiner_node_id: local_cfg.node_id.clone(),
            joiner_display_name: local_cfg.display_name.clone(),
            joiner_platform: local_cfg.platform,
            joiner_mesh_port: self.mesh_port(),
            joiner_manifest: local_bundle.signed_manifest,
            auth,
            joiner_workspaces: local_bundle.workspaces,
        };

        let http_resp = pairing_client
            .post(format!("{base_url}/mesh/v1/pair/join"))
            .json(&join_payload)
            .send()
            .await
            .map_err(|e| SymphonyError::Pairing(format!("pairing TLS connection failed: {e}")))?;

        if !http_resp.status().is_success() {
            let status = http_resp.status().as_u16();
            let raw = http_resp.text().await.unwrap_or_default();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(err_msg) = val.get("error").and_then(|v| v.as_str()) {
                    return Err(SymphonyError::Pairing(err_msg.to_string()));
                }
            }
            return Err(SymphonyError::Pairing(format!(
                "issuer rejected pairing (HTTP {status}): {raw}"
            )));
        }

        let joined: PairJoinResponse = http_resp
            .json()
            .await
            .map_err(|e| SymphonyError::Pairing(format!("invalid PairJoinResponse: {e}")))?;

        verify_signed_manifest(&joined.issuer_manifest)?;
        let issuer_id = joined.issuer_manifest.manifest.node_id.clone();

        // Persist newly issued identity into OS Keychain / 0600 fallback and hot-swap live TLS server!
        self.inner
            .cred_store
            .adopt_joined_identity(&joined.issued_identity)?;
        let new_server_tls = joined
            .issued_identity
            .build_mesh_server_config_allowing_pairing()?;

        if let Ok(mut tls_guard) = self.inner.server_tls_config.write() {
            *tls_guard = new_server_tls;
        }
        if let Ok(mut cred_guard) = self.inner.credentials.write() {
            cred_guard.identity = joined.issued_identity.clone();
            cred_guard.root_ca = None;
        }
        if let Ok(mdns_guard) = self.inner.mdns.read() {
            mdns_guard.update_advertisement(&build_local_txt_record(&joined.issued_identity));
        }

        let issuer_endpoint = SocketAddr::new(target_addr.ip(), joined.issuer_mesh_port);
        // Ensure `static_peers` remembers direct IP endpoints for routers with multicast isolation.
        let _ = self.add_static_peer(&issuer_endpoint.to_string());

        let issuer_ca_hash = sha256_hex(joined.issued_identity.ca_cert_pem.as_bytes());
        self.inner.record_authenticated_peer(
            &issuer_id,
            &issuer_ca_hash,
            issuer_endpoint,
            joined.issuer_manifest,
            joined.issuer_platform,
            true,
            Vec::new(),
            joined.issuer_workspaces,
            false,
            None,
        )?;

        // Immediately run full mutual TLS HTTP/2 + WebSocket capability & LAN blob sync!
        let _ = self.sync_peers_now().await;

        let overview = self.fleet_overview().await?;
        overview
            .paired_peers
            .into_iter()
            .find(|p| p.node_id == issuer_id.as_str())
            .ok_or_else(|| SymphonyError::Pairing("paired peer missing after sync".into()))
    }

    fn find_mdns_fingerprint_for_addr(&self, addr: SocketAddr) -> Option<String> {
        let guard = self.inner.mdns.read().ok()?;
        for peer in guard.snapshot(|_, _| false) {
            if peer.addresses.contains(&addr) {
                return Some(peer.txt.mesh_fingerprint);
            }
        }
        None
    }

    /// Immediately probes all known paired, static, and same-mesh mDNS peers over mTLS 1.3.
    pub async fn sync_peers_now(&self) -> Result<()> {
        self.sync_peers_with_extra(&[]).await
    }

    pub async fn sync_peers_with_extra(&self, extra_addrs: &[SocketAddr]) -> Result<()> {
        let local_cfg = self.inner.runtime.node_config()?;
        let local_identity = self.inner.current_identity()?;
        let local_announcement = self.inner.build_local_announcement().await?;
        let self_bound = self.bound_addr();

        let mut targets: Vec<(Option<NodeId>, SocketAddr)> = Vec::new();
        let mut seen_addrs: BTreeSet<SocketAddr> = BTreeSet::new();

        // 1. Discovered mDNS nodes belonging to the same `mesh_fingerprint`
        if let Ok(mdns_guard) = self.inner.mdns.read() {
            for disc in mdns_guard.snapshot(|_, _| false) {
                if disc.txt.mesh_fingerprint == local_identity.mesh_fingerprint
                    && disc.txt.node_id != local_cfg.node_id
                {
                    for &addr in &disc.addresses {
                        if seen_addrs.insert(addr) {
                            targets.push((Some(disc.txt.node_id.clone()), addr));
                        }
                    }
                }
            }
        }

        // 2. Previously paired peers from SQLite / memory
        if let Ok(saved_peers) = self.inner.runtime.store().list_peers() {
            for p in saved_peers {
                if p.node_id == local_cfg.node_id {
                    continue;
                }
                if let Some(ep_str) = p.endpoint.as_deref() {
                    if let Ok(sock) = ep_str.parse::<SocketAddr>() {
                        if seen_addrs.insert(sock) {
                            targets.push((Some(p.node_id.clone()), sock));
                        }
                        // If a peer previously bound an ephemeral fallback port and has since
                        // restarted onto `DEFAULT_MESH_PORT`, also probe the default port on its IP.
                        if sock.port() != DEFAULT_MESH_PORT {
                            let default_sock = SocketAddr::new(sock.ip(), DEFAULT_MESH_PORT);
                            if seen_addrs.insert(default_sock) {
                                targets.push((Some(p.node_id), default_sock));
                            }
                        }
                    }
                }
            }
        }

        // 3. Static peers from `node_config.json` + startup config
        for raw_ep in &local_cfg.static_peers {
            if let Ok(sock) = raw_ep.parse::<SocketAddr>() {
                if seen_addrs.insert(sock) {
                    targets.push((None, sock));
                }
            }
        }
        for &sock in extra_addrs {
            if seen_addrs.insert(sock) {
                targets.push((None, sock));
            }
        }

        let mut succeeded_peers: BTreeSet<NodeId> = BTreeSet::new();
        let mut failed_peers: BTreeSet<NodeId> = BTreeSet::new();

        for (known_id, addr) in targets {
            if addr.port() == self_bound.port()
                && (addr.ip() == self_bound.ip()
                    || addr.ip().is_loopback() && self_bound.ip().is_unspecified()
                    || addr.ip() == detect_primary_lan_ip())
            {
                continue;
            }
            if let Some(ref pid) = known_id {
                if succeeded_peers.contains(pid) {
                    continue;
                }
            }

            let probe_res = self
                .probe_single_peer(
                    &local_identity,
                    known_id.as_ref(),
                    addr,
                    &local_announcement,
                )
                .await;

            match probe_res {
                Ok(remote_id) => {
                    succeeded_peers.insert(remote_id);
                }
                Err(err) => {
                    debug!(peer_addr = %addr, error = %err, "mTLS peer sync probe unreachable");
                    if let Some(pid) = known_id {
                        failed_peers.insert(pid);
                    }
                }
            }
        }

        const INBOUND_ALIVE_GRACE_SECS: i64 = 12;
        let now = Utc::now();
        let mut went_offline: Vec<NodeId> = Vec::new();
        if let Ok(mut guard) = self.inner.live_peers.write() {
            for pid in failed_peers {
                if !succeeded_peers.contains(&pid) {
                    if let Some(entry) = guard.get_mut(&pid) {
                        let recently_announced_inbound = entry.last_inbound_at.is_some_and(|ts| {
                            now.signed_duration_since(ts).num_seconds() < INBOUND_ALIVE_GRACE_SECS
                        });
                        if !recently_announced_inbound {
                            if entry.online {
                                went_offline.push(pid.clone());
                            }
                            entry.online = false;
                        }
                    }
                }
            }
        }
        for offline_peer in went_offline {
            self.inner
                .reconcile_peer_live_streams(&offline_peer, Vec::new());
        }

        Ok(())
    }

    async fn probe_single_peer(
        &self,
        local_identity: &NodeIdentity,
        known_id: Option<&NodeId>,
        addr: SocketAddr,
        local_announcement: &NodeAnnouncementBundle,
    ) -> Result<NodeId> {
        let (client, base_url) = build_mtls_http_client(local_identity, known_id, addr)?;
        let resp = client
            .post(format!("{base_url}/mesh/v1/announce"))
            .timeout(Duration::from_secs(4))
            .json(local_announcement)
            .send()
            .await
            .map_err(|e| SymphonyError::Network(e.to_string()))?;

        if !resp.status().is_success() {
            return Err(SymphonyError::Network(format!(
                "announce returned HTTP {}",
                resp.status().as_u16()
            )));
        }

        let remote_bundle: NodeAnnouncementBundle = resp
            .json()
            .await
            .map_err(|e| SymphonyError::Network(format!("invalid announce bundle: {e}")))?;

        verify_signed_manifest(&remote_bundle.signed_manifest)?;
        let remote_id = remote_bundle.signed_manifest.manifest.node_id.clone();

        // Also run a lightweight mTLS 1.3 WebSocket Ping/Pong roundtrip to verify WS channel & measure RTT.
        let rtt_ms = probe_mtls_websocket_roundtrip(
            local_identity,
            &remote_id,
            addr,
            local_announcement.signed_manifest.clone(),
        )
        .await
        .ok()
        .map(|(_, rtt)| rtt);

        let existing_cert_hash = self
            .inner
            .runtime
            .store()
            .get_peer(&remote_id)?
            .map(|p| p.cert_sha256)
            .unwrap_or_else(|| remote_bundle.signed_manifest.public_key_hex.clone());

        let remote_endpoint = SocketAddr::new(addr.ip(), remote_bundle.mesh_port);
        let remote_digests = remote_bundle.chat_digests;
        let remote_deleted = remote_bundle.deleted_goal_ids;
        let remote_live_streams = remote_bundle.active_chat_streams;

        self.inner.record_authenticated_peer(
            &remote_id,
            &existing_cert_hash,
            remote_endpoint,
            remote_bundle.signed_manifest,
            remote_bundle.platform,
            remote_bundle.is_ca_issuer,
            remote_bundle.cached_models,
            remote_bundle.workspaces,
            true,
            rtt_ms,
        )?;

        self.inner
            .reconcile_peer_live_streams(&remote_id, remote_live_streams);

        self.inner
            .reconcile_peer_chats(
                remote_id.clone(),
                remote_endpoint,
                remote_digests,
                remote_deleted,
            )
            .await;

        Ok(remote_id)
    }

    /// Computes a full snapshot of the local node, elected Conductor, paired peers, and unpaired mDNS nodes.
    pub async fn fleet_overview(&self) -> Result<FleetOverviewSnapshot> {
        let cfg = self.inner.runtime.node_config()?;
        let local_manifest = self.inner.build_local_capability_manifest().await?;
        let local_fp = self.mesh_fingerprint();

        let saved_peers = self.inner.runtime.store().list_peers()?;
        let live_map: BTreeMap<NodeId, LivePeerEntry> = self
            .inner
            .live_peers
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut paired_ids = BTreeSet::new();
        let mut paired_views = Vec::new();
        let local_has_cached = !self.inner.list_shareable_local_blobs().is_empty();
        let mut election_candidates = vec![ElectionCandidate {
            manifest: local_manifest.clone(),
            platform: cfg.platform,
            has_cached_models: local_has_cached,
        }];

        for sp in saved_peers {
            if sp.node_id == cfg.node_id {
                continue;
            }
            paired_ids.insert(sp.node_id.clone());
            if let Some(live) = live_map.get(&sp.node_id) {
                if live.online {
                    election_candidates.push(ElectionCandidate {
                        manifest: live.manifest.clone(),
                        platform: live.platform,
                        has_cached_models: !live.cached_models.is_empty(),
                    });
                }
                paired_views.push(PairedPeerStatusView {
                    node_id: sp.node_id.to_string(),
                    display_name: live.manifest.display_name.clone(),
                    endpoint: Some(live.endpoint.to_string()),
                    cert_sha256: sp.cert_sha256,
                    online: live.online,
                    latency_ms: live.latency_ms,
                    platform: live.platform,
                    is_ca_issuer: live.is_ca_issuer,
                    manifest: Some(live.manifest.clone()),
                    cached_models: live.cached_models.clone(),
                    last_seen_at: live.last_seen_at,
                });
            } else {
                let platform = sp
                    .last_manifest
                    .as_ref()
                    .map(|m| PlatformTarget::from_os_arch(m.os, m.arch))
                    .unwrap_or(PlatformTarget::LinuxX86_64);
                paired_views.push(PairedPeerStatusView {
                    node_id: sp.node_id.to_string(),
                    display_name: sp.display_name,
                    endpoint: sp.endpoint,
                    cert_sha256: sp.cert_sha256,
                    online: false,
                    latency_ms: None,
                    platform,
                    is_ca_issuer: false,
                    manifest: sp.last_manifest,
                    cached_models: Vec::new(),
                    last_seen_at: sp.last_seen_at,
                });
            }
        }

        // Also include any live same-mesh peers discovered via mDNS that haven't been listed yet.
        for (pid, live) in &live_map {
            if *pid != cfg.node_id && !paired_ids.contains(pid) {
                paired_ids.insert(pid.clone());
                if live.online {
                    election_candidates.push(ElectionCandidate {
                        manifest: live.manifest.clone(),
                        platform: live.platform,
                        has_cached_models: !live.cached_models.is_empty(),
                    });
                }
                paired_views.push(PairedPeerStatusView {
                    node_id: pid.to_string(),
                    display_name: live.manifest.display_name.clone(),
                    endpoint: Some(live.endpoint.to_string()),
                    cert_sha256: live.cert_sha256.clone(),
                    online: live.online,
                    latency_ms: live.latency_ms,
                    platform: live.platform,
                    is_ca_issuer: live.is_ca_issuer,
                    manifest: Some(live.manifest.clone()),
                    cached_models: live.cached_models.clone(),
                    last_seen_at: live.last_seen_at,
                });
            }
        }

        let elected_conductor = elect_conductor(&election_candidates, &ConductorWeights::default())
            .map(|score| {
                let is_local = score.node_id == cfg.node_id;
                let (display_name, loaded_model) = if is_local {
                    (
                        local_manifest.display_name.clone(),
                        local_manifest.compute.loaded_model.clone(),
                    )
                } else if let Some(p) = live_map.get(&score.node_id) {
                    (
                        p.manifest.display_name.clone(),
                        p.manifest.compute.loaded_model.clone(),
                    )
                } else {
                    (score.node_id.to_string(), None)
                };
                ElectedConductorView {
                    node_id: score.node_id.to_string(),
                    display_name,
                    loaded_model,
                    total_score: score.total_score,
                    is_local,
                }
            });

        let discovered_unpaired = self
            .inner
            .mdns
            .read()
            .map(|mg| {
                mg.snapshot(|id, fp| paired_ids.contains(id) || fp == local_fp)
                    .into_iter()
                    .filter(|d| !d.paired)
                    .collect()
            })
            .unwrap_or_default();

        let local_view = FleetLocalNodeView {
            manifest: local_manifest,
            platform: cfg.platform,
            share_preset: IdleSharePreset::from_policy(&cfg.idle_policy),
            idle_status: self.inner.runtime.idle_status(),
            idle_policy: cfg.idle_policy,
            mesh_port: self.mesh_port(),
            mesh_bind_addr: self.bound_addr().to_string(),
            primary_lan_endpoint: self.inner.advertised_host_endpoint(),
            mesh_fingerprint: local_fp,
            secret_backend: self.secret_backend(),
            is_ca_issuer: self.is_ca_issuer(),
            static_peers: cfg.static_peers,
            cached_models: self.inner.list_shareable_local_blobs(),
        };

        let recent_yield_events = self
            .inner
            .recent_yield_events
            .read()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();

        Ok(FleetOverviewSnapshot {
            local_node: local_view,
            elected_conductor,
            paired_peers: paired_views,
            discovered_unpaired,
            recent_yield_events,
        })
    }

    pub fn set_share_preset(&self, preset: IdleSharePreset) -> Result<IdlePolicyConfig> {
        let updated = self.inner.runtime.update_node_config(|cfg| match preset {
            IdleSharePreset::PluggedInOnly => {
                cfg.idle_policy.share_enabled = true;
                cfg.idle_policy.require_ac_power = true;
                cfg.idle_policy.paused_until_epoch_secs = None;
            }
            IdleSharePreset::AlwaysWhenIdle => {
                cfg.idle_policy.share_enabled = true;
                cfg.idle_policy.require_ac_power = false;
                cfg.idle_policy.paused_until_epoch_secs = None;
            }
            IdleSharePreset::Paused => {
                cfg.idle_policy.share_enabled = false;
                cfg.idle_policy.paused_until_epoch_secs = None;
            }
        })?;
        Ok(updated.idle_policy)
    }

    pub async fn add_static_peer(&self, endpoint: &str) -> Result<Vec<String>> {
        let addr = resolve_endpoint_addr(endpoint).await?;
        let canonical = addr.to_string();
        let updated = self.inner.runtime.update_node_config(|cfg| {
            if !cfg.static_peers.contains(&canonical) {
                cfg.static_peers.push(canonical);
            }
        })?;
        let _ = self.sync_peers_with_extra(&[addr]).await;
        Ok(updated.static_peers)
    }

    pub fn remove_static_peer(&self, endpoint: &str) -> Result<Vec<String>> {
        let trimmed = endpoint.trim();
        let updated = self.inner.runtime.update_node_config(|cfg| {
            cfg.static_peers.retain(|p| p != trimmed);
        })?;
        Ok(updated.static_peers)
    }

    pub fn remove_paired_peer(&self, node_id_raw: &str) -> Result<bool> {
        let node_id = NodeId::new(node_id_raw)?;
        let removed = self.inner.runtime.store().remove_peer(&node_id)?;
        if let Ok(mut guard) = self.inner.live_peers.write() {
            guard.remove(&node_id);
        }
        if let Err(err) = self
            .inner
            .runtime
            .store()
            .prune_peer_workspaces(&node_id, &[])
        {
            warn!(
                peer_id = %node_id,
                error = %err,
                "failed pruning workspaces for removed peer"
            );
        }
        Ok(removed.is_some())
    }

    /// Creates a new chat session (optionally scoped to a project `workspace_id`)
    /// and immediately broadcasts it to all connected peers across the network.
    pub async fn create_chat_session(
        &self,
        workspace_id: Option<Uuid>,
        title: Option<String>,
    ) -> Result<Goal> {
        let goal = self
            .inner
            .runtime
            .create_chat_session_in_workspace(workspace_id, title)?;
        self.inner.broadcast_goal_bundle(goal.id).await;
        Ok(goal)
    }

    /// Deletes a chat session locally and propagates the deletion to all connected peers.
    pub async fn delete_chat_session(&self, goal_id: Uuid) -> Result<bool> {
        let deleted = self.inner.runtime.delete_chat_session(goal_id)?;
        if deleted {
            self.inner.broadcast_goal_deleted(goal_id).await;
        }
        Ok(deleted)
    }

    /// Broadcasts the current `GoalDetailBundle` (messages, tool invocations, tasks, artifacts)
    /// for `goal_id` to all online paired peers.
    pub async fn broadcast_goal_bundle(&self, goal_id: Uuid) {
        self.inner.broadcast_goal_bundle(goal_id).await;
    }

    /// If `goal_id` still has the default `"New Chat"` title, uses the routed LLM (local or remote mesh peer)
    /// to summarize `prompt` into a concise title, persists it in SQLite, and broadcasts the updated bundle.
    ///
    /// Returns `Ok(Some(new_title))` when the title was updated, or `Ok(None)` when the session already
    /// had a custom title or the LLM produced no usable title.
    pub async fn summarize_chat_session_title(
        &self,
        goal_id: Uuid,
        prompt: &str,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
    ) -> Result<Option<String>> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let Some(goal) = self.inner.runtime.store().get_goal(goal_id)? else {
            return Err(SymphonyError::NotFound(format!("chat session {goal_id}")));
        };
        if !is_default_chat_title(&goal.title) {
            return Ok(None);
        }

        let local_cfg = self.inner.runtime.node_config()?;
        let sup = self.inner.runtime.supervisor().status().await;
        let local_installed = self.inner.runtime.store().list_installed_models()?;
        let local_can_run = sup.state == SupervisorState::Ready
            || (!local_installed.is_empty() && self.inner.runtime.resolve_llama_binary().is_some());

        let clean_target = target_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "auto");

        let maybe_title = if clean_target == Some("local")
            || clean_target == Some(local_cfg.node_id.as_str())
        {
            self.inner
                .runtime
                .summarize_chat_title(trimmed, model_id_hint)
                .await?
        } else if let Some(explicit_peer_str) = clean_target {
            let peer_id = NodeId::new(explicit_peer_str)?;
            self.summarize_title_from_remote_peer(trimmed, model_id_hint, &peer_id)
                .await?
        } else {
            let local_warm_matches = sup.state == SupervisorState::Ready
                && model_id_hint
                    .as_deref()
                    .map(|hint| sup.loaded_model_id.as_deref() == Some(hint))
                    .unwrap_or(true);

            if local_warm_matches {
                self.inner
                    .runtime
                    .summarize_chat_title(trimmed, model_id_hint)
                    .await?
            } else {
                if !local_can_run {
                    let _ = self.sync_peers_now().await;
                }
                let overview = self.fleet_overview().await?;
                if let Some(ref elected) = overview.elected_conductor {
                    if !elected.is_local {
                        let remote_id = NodeId::new(&elected.node_id)?;
                        self.summarize_title_from_remote_peer(trimmed, model_id_hint, &remote_id)
                            .await?
                    } else if local_can_run {
                        self.inner
                            .runtime
                            .summarize_chat_title(trimmed, model_id_hint)
                            .await?
                    } else {
                        None
                    }
                } else if local_can_run {
                    self.inner
                        .runtime
                        .summarize_chat_title(trimmed, model_id_hint)
                        .await?
                } else {
                    let fallback_peer = {
                        let guard = self.inner.live_peers.read().ok();
                        guard.and_then(|g| {
                            g.values()
                                .find(|p| {
                                    p.online
                                        && p.manifest.compute.share_enabled
                                        && p.manifest.has_capability(NodeCapability::Inference)
                                })
                                .map(|p| p.node_id.clone())
                        })
                    };
                    if let Some(peer_id) = fallback_peer {
                        self.summarize_title_from_remote_peer(trimmed, model_id_hint, &peer_id)
                            .await?
                    } else {
                        None
                    }
                }
            }
        };

        if let Some(ref title) = maybe_title {
            self.inner.runtime.store().update_goal_title(goal_id, title)?;
            self.inner.publish_live_chat_event(
                MeshLiveChatEvent::TitleUpdated {
                    goal_id,
                    title: title.clone(),
                },
                true,
            );
            self.inner.broadcast_goal_bundle(goal_id).await;
        }
        Ok(maybe_title)
    }

    /// Single unified chat execution pipeline shared identically across Tauri (macOS, Linux,
    /// Android) and `symphony-daemon` HTTP API.
    ///
    /// Handles title summarization, routed workspace Plan/Agent execution (running on the
    /// workspace owner while honoring `target_node_id` for LLM inference), and routed plain chat
    /// — publishing every live event onto the mesh-wide sync bus so all devices stay in sync.
    /// Reads a content-addressed attachment blob locally, or fetches & caches it from an online
    /// paired peer over mTLS 1.3 (`GET /mesh/v1/attachments/:sha256`).
    pub async fn get_attachment_blob(&self, sha256: &str) -> Result<Option<Vec<u8>>> {
        if let Some(local) = self.inner.runtime.paths().read_attachment_blob(sha256)? {
            return Ok(Some(local));
        }
        let peers: Vec<LivePeerEntry> = self
            .inner
            .live_peers
            .read()
            .ok()
            .map(|g| g.values().filter(|p| p.online).cloned().collect())
            .unwrap_or_default();
        if peers.is_empty() {
            return Ok(None);
        }
        let local_identity = self.inner.current_identity()?;
        for peer in peers {
            let Ok((client, base_url)) =
                build_mtls_http_client(&local_identity, Some(&peer.node_id), peer.endpoint)
            else {
                continue;
            };
            let url = format!("{base_url}/mesh/v1/attachments/{sha256}");
            if let Ok(resp) = client.get(&url).timeout(Duration::from_secs(5)).send().await {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        let raw = bytes.to_vec();
                        let _ = self.inner.runtime.paths().write_attachment_blob(&raw);
                        return Ok(Some(raw));
                    }
                }
            }
        }
        Ok(None)
    }

    pub async fn send_chat_turn(
        &self,
        req: SendChatTurnRequest,
        mcp_override: Option<&symphony_skills::McpClientManager>,
        tx: Option<tokio::sync::mpsc::UnboundedSender<RemoteAgentChatSseEvent>>,
    ) -> Result<ChatTurnResponse> {
        let (cancel_token, _cancel_guard) = self.inner.runtime.begin_goal_turn(req.goal_id);
        let needs_title_summary = self
            .inner
            .runtime
            .store()
            .get_goal(req.goal_id)
            .ok()
            .flatten()
            .is_some_and(|g| is_default_chat_title(&g.title));

        if needs_title_summary && !req.content.trim().is_empty() {
            let summary_res = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    return Err(SymphonyError::Inference("generation cancelled".into()));
                }
                res = self.summarize_chat_session_title(
                    req.goal_id,
                    &req.content,
                    req.model_id.clone(),
                    req.target_node_id.clone(),
                ) => res,
            };
            if let Err(err) = summary_res {
                debug!(
                    goal_id = %req.goal_id,
                    error = %err,
                    "chat title summarization skipped"
                );
            }
        }

        if cancel_token.is_cancelled() {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }

        let normalized_mode = req
            .agent_mode
            .as_deref()
            .map(str::trim)
            .unwrap_or("chat")
            .to_ascii_lowercase();

        if matches!(normalized_mode.as_str(), "plan" | "agent") {
            let maybe_workspace = self
                .inner
                .runtime
                .store()
                .get_goal(req.goal_id)
                .ok()
                .flatten()
                .and_then(|g| g.workspace_id)
                .and_then(|wid| {
                    self.inner
                        .runtime
                        .store()
                        .get_workspace(wid)
                        .ok()
                        .flatten()
                });

            if let Some(workspace) = maybe_workspace {
                let read_only = normalized_mode == "plan";
                let local_cfg = self.inner.runtime.node_config()?;
                let mcp = mcp_override.unwrap_or(&self.inner.mcp_manager);
                let remote_owner = workspace
                    .owner_node_id
                    .as_ref()
                    .filter(|owner| **owner != local_cfg.node_id)
                    .cloned();

                return if let Some(owner_id) = remote_owner {
                    agent_chat::run_remote_workspace_agent_turn(
                        self,
                        mcp,
                        req.goal_id,
                        workspace,
                        &owner_id,
                        req.content,
                        req.attachments,
                        req.model_id,
                        req.target_node_id,
                        req.thinking_level,
                        read_only,
                        tx,
                        Some(cancel_token),
                    )
                    .await
                } else {
                    agent_chat::run_workspace_agent_turn_on_node(
                        self,
                        mcp,
                        req.goal_id,
                        workspace,
                        req.content,
                        req.attachments,
                        req.model_id,
                        req.target_node_id,
                        req.thinking_level,
                        read_only,
                        tx,
                        None,
                        Some(cancel_token),
                    )
                    .await
                };
            }
        }

        let tx_delta = tx.clone();
        self.send_routed_chat_streaming_with_attachments_cancellable(
            req.goal_id,
            req.content,
            req.attachments,
            req.model_id,
            req.target_node_id,
            req.thinking_level,
            Some(cancel_token),
            move |delta| {
                if let Some(ref sender) = tx_delta {
                    let _ = sender.send(RemoteAgentChatSseEvent::Delta {
                        delta: delta.to_string(),
                    });
                }
            },
        )
        .await
    }

    async fn summarize_title_from_remote_peer(
        &self,
        prompt: &str,
        model_id_hint: Option<String>,
        peer_id: &NodeId,
    ) -> Result<Option<String>> {
        let peer_entry = {
            let guard = self
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?;
            guard.get(peer_id).cloned()
        }
        .ok_or_else(|| {
            SymphonyError::NotFound(format!("paired peer '{peer_id}' is not online"))
        })?;

        if !peer_entry.online {
            return Err(SymphonyError::Network(format!(
                "paired peer '{}' ({}) is currently offline",
                peer_entry.manifest.display_name, peer_id
            )));
        }

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;
        let sanitized_model =
            agent_chat::sanitize_remote_model_hint(&peer_entry, model_id_hint.as_deref());

        let resp = client
            .post(format!("{base_url}/mesh/v1/chat/completions"))
            .json(&RemoteChatRequest {
                messages: build_chat_title_messages(prompt),
                model_id: sanitized_model,
                temperature: Some(0.2),
                stream: false,
                thinking_level: Some(symphony_core::domain::ThinkingLevel::Off),
                agent_messages: Vec::new(),
                tools: Vec::new(),
                goal_id: None,
            })
            .send()
            .await
            .map_err(|e| SymphonyError::Network(format!("remote title summary request failed: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            return Err(SymphonyError::Network(format!(
                "remote peer title summary returned HTTP {status}: {raw}"
            )));
        }

        let done: RemoteChatDonePayload = resp
            .json()
            .await
            .map_err(|e| SymphonyError::Network(format!("invalid remote title summary payload: {e}")))?;
        Ok(sanitize_chat_title(&done.content))
    }

    /// Routes a chat prompt either locally or across the LAN over mutual TLS 1.3 SSE (`PLAN.md` §9 Phase 2).
    ///
    /// - When this device has no loaded/installed model, prompts seamlessly stream from the elected Conductor
    ///   (or highest-scoring online paired peer) and persist locally in SQLite WAL.
    /// - Callers can also explicitly target `"local"` or a specific peer `NodeId`.
    /// - After each turn completes, the updated chat bundle is broadcast to all connected peers.
    pub async fn send_routed_chat_streaming<F>(
        &self,
        goal_id: Uuid,
        content: String,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
        on_delta: F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        self.send_routed_chat_streaming_with_thinking(
            goal_id,
            content,
            model_id_hint,
            target_node_id,
            None,
            on_delta,
        )
        .await
    }

    pub async fn send_routed_chat_streaming_with_thinking<F>(
        &self,
        goal_id: Uuid,
        content: String,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        on_delta: F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        self.send_routed_chat_streaming_with_attachments(
            goal_id,
            content,
            Vec::new(),
            model_id_hint,
            target_node_id,
            thinking_level,
            on_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_routed_chat_streaming_with_attachments<F>(
        &self,
        goal_id: Uuid,
        content: String,
        attachments: Vec<symphony_core::domain::ChatAttachmentInput>,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        on_delta: F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        self.send_routed_chat_streaming_with_attachments_cancellable(
            goal_id,
            content,
            attachments,
            model_id_hint,
            target_node_id,
            thinking_level,
            None,
            on_delta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_routed_chat_streaming_with_attachments_cancellable<F>(
        &self,
        goal_id: Uuid,
        content: String,
        attachments: Vec<symphony_core::domain::ChatAttachmentInput>,
        model_id_hint: Option<String>,
        target_node_id: Option<String>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        external_cancel: Option<CancellationToken>,
        mut on_delta: F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        let trimmed = content.trim().to_string();
        if trimmed.is_empty() && attachments.is_empty() {
            return Err(SymphonyError::Validation(
                "chat prompt cannot be empty".into(),
            ));
        }

        if self.inner.runtime.store().get_goal(goal_id)?.is_none() {
            return Err(SymphonyError::NotFound(format!("chat session {goal_id}")));
        }

        let (cancel_token, _cancel_guard) = match external_cancel {
            Some(tok) => (tok, None),
            None => {
                let (tok, guard) = self.inner.runtime.begin_goal_turn(goal_id);
                (tok, Some(guard))
            }
        };
        if cancel_token.is_cancelled() {
            return Err(SymphonyError::Inference("generation cancelled".into()));
        }

        let local_cfg = self.inner.runtime.node_config()?;
        let (needs_vision, needs_audio) =
            symphony_inference::required_modalities_for_inputs(&attachments);
        let route = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            res = agent_chat::resolve_inference_route_for_modalities(
                self,
                target_node_id.as_deref(),
                model_id_hint.as_deref(),
                needs_vision,
                needs_audio,
            ) => res?,
        };

        let live_turn_guard = LiveTurnGuard::start(
            self.inner.clone(),
            goal_id,
            local_cfg.node_id.to_string(),
            true,
        );

        let inner_delta = self.inner.clone();
        let mut forward_delta = |delta: &str| {
            if !delta.is_empty() {
                inner_delta.publish_live_chat_event(
                    MeshLiveChatEvent::Delta {
                        goal_id,
                        delta: delta.to_string(),
                    },
                    true,
                );
            }
            on_delta(delta);
        };

        let result = match route {
            agent_chat::InferenceRoute::Local => {
                self.inner
                    .runtime
                    .send_chat_turn_with_attachments_cancellable(
                        goal_id,
                        &trimmed,
                        &attachments,
                        model_id_hint,
                        thinking_level,
                        Some(cancel_token),
                        &mut forward_delta,
                    )
                    .await
            }
            agent_chat::InferenceRoute::Remote(peer_id) => {
                self.stream_chat_from_remote_peer(
                    goal_id,
                    &trimmed,
                    &attachments,
                    model_id_hint,
                    thinking_level,
                    &peer_id,
                    cancel_token,
                    &mut forward_delta,
                )
                .await
            }
        };

        match result {
            Ok(res) => {
                self.inner.broadcast_goal_bundle(goal_id).await;
                live_turn_guard.finish(None);
                Ok(res)
            }
            Err(err) => {
                live_turn_guard.finish(Some(err.to_string()));
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_chat_from_remote_peer<F>(
        &self,
        goal_id: Uuid,
        prompt: &str,
        attachments: &[symphony_core::domain::ChatAttachmentInput],
        model_id_hint: Option<String>,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        peer_id: &NodeId,
        cancel_token: CancellationToken,
        on_delta: &mut F,
    ) -> Result<ChatTurnResponse>
    where
        F: FnMut(&str) + Send,
    {
        let peer_entry = {
            let guard = self
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?;
            guard.get(peer_id).cloned()
        }
        .ok_or_else(|| {
            SymphonyError::NotFound(format!("paired peer '{peer_id}' is not online"))
        })?;

        if !peer_entry.online {
            return Err(SymphonyError::Network(format!(
                "paired peer '{}' ({}) is currently offline",
                peer_entry.manifest.display_name, peer_id
            )));
        }

        let (needs_vision, needs_audio) =
            symphony_inference::required_modalities_for_inputs(attachments);
        if needs_vision && !peer_entry.manifest.compute.supports_vision {
            return Err(SymphonyError::Validation(format!(
                "Peer '{}' does not advertise vision (mmproj) support on its active model.",
                peer_entry.manifest.display_name
            )));
        }
        if needs_audio && !peer_entry.manifest.compute.supports_audio {
            return Err(SymphonyError::Validation(format!(
                "Peer '{}' does not advertise audio support on its active model.",
                peer_entry.manifest.display_name
            )));
        }

        let persisted_attachments =
            symphony_inference::persist_chat_attachments(self.inner.runtime.paths(), attachments)?;

        let local_cfg = self.inner.runtime.node_config()?;
        let user_msg = self.inner.runtime.store().append_message_with_attachments(
            goal_id,
            None,
            MessageRole::User,
            Some(local_cfg.node_id),
            prompt,
            persisted_attachments,
        )?;

        let history = self
            .inner
            .runtime
            .store()
            .list_messages_for_goal(goal_id)?;
        let include_media =
            peer_entry.manifest.compute.supports_vision || peer_entry.manifest.compute.supports_audio;
        let mut llm_messages = Vec::with_capacity(history.len() + 1);
        llm_messages.push(ChatMessageInput::text("system", DEFAULT_SYSTEM_PROMPT));
        for m in history {
            let role = match m.sender_role {
                MessageRole::User => "user",
                MessageRole::Conductor | MessageRole::Worker => "assistant",
                MessageRole::System => "system",
            };
            if role == "assistant" {
                if let Some(last) = llm_messages.last_mut().filter(|msg| msg.role == "assistant") {
                    last.content.push_text_paragraph(&m.content);
                    continue;
                }
            }
            let mc = symphony_inference::build_message_content_with_attachments(
                self.inner.runtime.paths(),
                &m.content,
                &m.attachments,
                include_media,
            )?;
            llm_messages.push(ChatMessageInput {
                role: role.to_string(),
                content: mc,
            });
        }

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;
        let sanitized_model =
            agent_chat::sanitize_remote_model_hint(&peer_entry, model_id_hint.as_deref());

        if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
            active.insert(goal_id, peer_id.clone());
        }

        let resp_res = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => {
                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                    active.remove(&goal_id);
                }
                let mesh_abort = self.clone();
                let peer_abort = peer_id.clone();
                tokio::spawn(async move {
                    let _ = mesh_abort
                        .send_remote_abort_to_peer(&peer_abort, Some(goal_id))
                        .await;
                });
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            r = client
                .post(format!("{base_url}/mesh/v1/chat/completions"))
                .json(&RemoteChatRequest {
                    messages: llm_messages,
                    model_id: sanitized_model,
                    temperature: Some(0.3),
                    stream: true,
                    thinking_level,
                    agent_messages: Vec::new(),
                    tools: Vec::new(),
                    goal_id: Some(goal_id),
                })
                .send() => r,
        };

        let resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                    active.remove(&goal_id);
                }
                return Err(SymphonyError::Network(format!(
                    "remote peer chat request failed: {e}"
                )));
            }
        };

        if !resp.status().is_success() {
            if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                active.remove(&goal_id);
            }
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(msg) = v.get("error").and_then(|s| s.as_str()) {
                    return Err(SymphonyError::Inference(msg.to_string()));
                }
            }
            return Err(SymphonyError::Network(format!(
                "remote peer returned HTTP {status}: {raw}"
            )));
        }

        let mut sse_buf = String::new();
        let mut partial_content = String::new();
        let mut final_done: Option<RemoteChatDonePayload> = None;
        let mut was_cancelled = false;
        let mut stream = resp.bytes_stream();

        loop {
            let next_chunk = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    was_cancelled = true;
                    break;
                }
                c = stream.next() => c,
            };
            let Some(chunk_res) = next_chunk else {
                break;
            };
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                        active.remove(&goal_id);
                    }
                    return Err(SymphonyError::Network(format!(
                        "remote mTLS SSE stream error: {e}"
                    )));
                }
            };
            sse_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(idx) = sse_buf.find('\n') {
                let line = sse_buf[..idx].trim().to_string();
                sse_buf.drain(..=idx);
                if let Some(raw_data) = line.strip_prefix("data:") {
                    let payload = raw_data.trim();
                    if payload.is_empty() {
                        continue;
                    }
                    if let Ok(evt) = serde_json::from_str::<RemoteChatSseEvent>(payload) {
                        match evt {
                            RemoteChatSseEvent::Delta { delta } => {
                                partial_content.push_str(&delta);
                                on_delta(&delta);
                            }
                            RemoteChatSseEvent::Done { payload } => {
                                final_done = Some(payload);
                            }
                            RemoteChatSseEvent::Yielded { event } => {
                                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                                    active.remove(&goal_id);
                                }
                                self.inner.record_yield_event(event.clone());
                                return Err(SymphonyError::Preempted {
                                    reason: format!(
                                        "worker {} yielded ({:?}) in {}ms",
                                        event.worker_node_id, event.reason, event.abort_latency_ms
                                    ),
                                });
                            }
                            RemoteChatSseEvent::Error { error } => {
                                if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
                                    active.remove(&goal_id);
                                }
                                return Err(SymphonyError::Inference(error));
                            }
                        }
                    }
                }
            }
        }
        drop(stream);

        if let Ok(mut active) = self.inner.active_remote_chat_peers.lock() {
            active.remove(&goal_id);
        }

        if was_cancelled {
            let mesh_abort = self.clone();
            let peer_abort = peer_id.clone();
            tokio::spawn(async move {
                let _ = mesh_abort
                    .send_remote_abort_to_peer(&peer_abort, Some(goal_id))
                    .await;
            });
            if partial_content.trim().is_empty() {
                return Err(SymphonyError::Inference("generation cancelled".into()));
            }
            let assistant_msg = self.inner.runtime.store().append_message(
                goal_id,
                None,
                MessageRole::Conductor,
                Some(peer_id.clone()),
                &partial_content,
            )?;
            return Ok(ChatTurnResponse {
                goal_id,
                user_message: user_msg,
                assistant_message: assistant_msg,
                tokens_generated: 0,
                tok_per_sec: 0.0,
                model_id: peer_entry
                    .manifest
                    .compute
                    .loaded_model
                    .clone()
                    .unwrap_or_else(|| "remote".into()),
                routed_node_id: Some(peer_id.to_string()),
                routed_display_name: Some(peer_entry.manifest.display_name.clone()),
            });
        }

        let done = final_done.ok_or_else(|| {
            SymphonyError::Network(
                "remote peer mTLS stream closed before delivering final completion".into(),
            )
        })?;

        let assistant_msg = self.inner.runtime.store().append_message(
            goal_id,
            None,
            MessageRole::Conductor,
            Some(peer_id.clone()),
            &done.content,
        )?;

        Ok(ChatTurnResponse {
            goal_id,
            user_message: user_msg,
            assistant_message: assistant_msg,
            tokens_generated: done.tokens_generated,
            tok_per_sec: done.tok_per_sec,
            model_id: done.model_id,
            routed_node_id: Some(done.responder_node_id),
            routed_display_name: Some(done.responder_display_name),
        })
    }

    /// Aborts active generation for a specific chat goal (if provided) or all active chats.
    pub async fn abort_chat_for_goal(&self, goal_id: Option<Uuid>) -> bool {
        let Some(gid) = goal_id else {
            return self.abort_active_chat().await;
        };
        let local_aborted = self.inner.runtime.abort_goal_generation(gid);
        let remote_peer = self
            .inner
            .active_remote_chat_peers
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&gid))
            .or_else(|| {
                let local_id = self
                    .inner
                    .runtime
                    .node_config()
                    .ok()
                    .map(|c| c.node_id.to_string());
                self.inner.active_chat_streams.read().ok().and_then(|g| {
                    g.get(&gid).and_then(|snap| {
                        if local_id.as_deref() == Some(snap.origin_node_id.as_str()) {
                            None
                        } else {
                            NodeId::new(&snap.origin_node_id).ok()
                        }
                    })
                })
            });

        if let Some(peer_id) = remote_peer {
            let remote_aborted = self.send_remote_abort_to_peer(&peer_id, Some(gid)).await;
            if !local_aborted && !remote_aborted {
                let had_stale = self
                    .inner
                    .active_chat_streams
                    .read()
                    .ok()
                    .is_some_and(|g| g.contains_key(&gid));
                if had_stale {
                    self.inner.publish_live_chat_event(
                        MeshLiveChatEvent::TurnFinished {
                            goal_id: gid,
                            error: Some("generation cancelled".into()),
                        },
                        false,
                    );
                }
            }
            return local_aborted || remote_aborted;
        }
        if !local_aborted {
            let had_stale = self
                .inner
                .active_chat_streams
                .read()
                .ok()
                .is_some_and(|g| g.contains_key(&gid));
            if had_stale {
                self.inner.publish_live_chat_event(
                    MeshLiveChatEvent::TurnFinished {
                        goal_id: gid,
                        error: Some("generation cancelled".into()),
                    },
                    true,
                );
            }
        }
        local_aborted
    }

    pub(crate) async fn send_remote_abort_to_peer(
        &self,
        peer_id: &NodeId,
        goal_id: Option<Uuid>,
    ) -> bool {
        let entry = self
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(peer_id).cloned());
        if let (Some(peer), Ok(ident)) = (entry, self.inner.current_identity()) {
            if let Ok((client, base_url)) =
                build_mtls_http_client(&ident, Some(peer_id), peer.endpoint)
            {
                if let Ok(resp) = client
                    .post(format!("{base_url}/mesh/v1/chat/abort"))
                    .timeout(Duration::from_secs(3))
                    .json(&RemoteAbortRequest { goal_id })
                    .send()
                    .await
                {
                    if let Ok(ab) = resp.json::<RemoteAbortResponse>().await {
                        return ab.aborted;
                    }
                }
            }
        }
        false
    }

    /// Aborts active local generation or forwards an abort RPC over mTLS 1.3 to active remote peers.
    pub async fn abort_active_chat(&self) -> bool {
        let local_aborted = self.inner.runtime.abort_generation();
        let remote_peers: Vec<(Uuid, NodeId)> = self
            .inner
            .active_remote_chat_peers
            .lock()
            .ok()
            .map(|mut g| {
                let peers: Vec<(Uuid, NodeId)> =
                    g.iter().map(|(gid, pid)| (*gid, pid.clone())).collect();
                g.clear();
                peers
            })
            .unwrap_or_default();

        let mut any_remote_aborted = false;
        for (gid, peer_id) in remote_peers {
            if self.send_remote_abort_to_peer(&peer_id, Some(gid)).await {
                any_remote_aborted = true;
            }
        }
        local_aborted || any_remote_aborted
    }

    /// Dispatches a preemptible inference subtask across eligible idle mesh workers (`IDLE_ELIGIBLE` or `MODEL_WARM`),
    /// seamlessly re-queuing on the next idle peer (or local Conductor fallback) if a worker yields (`<500ms` contract).
    pub async fn dispatch_inference_subtask<F>(
        &self,
        req: SubtaskDispatchRequest,
        mut on_delta: F,
    ) -> Result<SubtaskDispatchResult>
    where
        F: FnMut(&str) + Send,
    {
        let prompt = req.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(SymphonyError::Validation(
                "subtask prompt cannot be empty".into(),
            ));
        }

        let task_id = Uuid::new_v4();
        let mut excluded: Vec<NodeId> = Vec::new();
        let mut yield_history: Vec<YieldEvent> = Vec::new();
        let local_cfg = self.inner.runtime.node_config()?;

        // Attempt up to 4 worker handoffs across idle LAN peers before falling back to local Conductor execution.
        for _attempt in 0..4 {
            let candidate_peer = if let Some(ref pref) = req
                .preferred_worker_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "auto")
            {
                let pid = NodeId::new(*pref)?;
                (!excluded.contains(&pid) && pid != local_cfg.node_id).then_some(pid)
            } else {
                let remote_candidates: Vec<ElectionCandidate> = self
                    .inner
                    .live_peers
                    .read()
                    .map(|g| {
                        g.values()
                            .filter(|p| p.online)
                            .map(|p| ElectionCandidate {
                                manifest: p.manifest.clone(),
                                platform: p.platform,
                                has_cached_models: !p.cached_models.is_empty(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                rank_idle_workers(&remote_candidates, &excluded)
                    .into_iter()
                    .next()
            };

            let Some(worker_id) = candidate_peer else {
                break;
            };

            let lease_id = Uuid::new_v4();
            match self
                .execute_subtask_on_remote_worker(
                    &worker_id,
                    task_id,
                    lease_id,
                    &prompt,
                    req.system_prompt.clone(),
                    req.model_id.clone(),
                    &mut on_delta,
                )
                .await
            {
                Ok(PreemptibleSubtaskStep::Completed(done)) => {
                    return Ok(SubtaskDispatchResult {
                        task_id,
                        content: done.content,
                        tokens_generated: done.tokens_generated,
                        tok_per_sec: done.tok_per_sec,
                        model_id: done.model_id,
                        completed_by_node_id: done.responder_node_id,
                        completed_by_display_name: done.responder_display_name,
                        yield_history,
                    });
                }
                Ok(PreemptibleSubtaskStep::Yielded(ev)) => {
                    info!(
                        worker = %ev.worker_node_id,
                        reason = ?ev.reason,
                        abort_latency_ms = ev.abort_latency_ms,
                        "worker yielded active subtask; re-queuing to next eligible node"
                    );
                    self.inner.record_yield_event(ev.clone());
                    excluded.push(worker_id);
                    yield_history.push(ev);
                }
                Err(err) => {
                    debug!(worker = %worker_id, error = %err, "remote worker subtask attempt failed; failing over");
                    excluded.push(worker_id);
                }
            }
        }

        // Fallback: execute on local Conductor runtime if local host has an installed model & `llama-server`.
        let sys_prompt = req
            .system_prompt
            .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
        let messages = vec![
            ChatMessageInput::text("system", sys_prompt),
            ChatMessageInput::text("user", prompt),
        ];

        self.inner
            .runtime
            .ensure_model_ready(req.model_id.as_deref())
            .await?;
        let out = self
            .inner
            .runtime
            .supervisor()
            .stream_chat_completion(&messages, Some(0.3), &mut on_delta)
            .await?;
        let _ = self
            .inner
            .runtime
            .store()
            .update_model_benchmark(&out.model_id, out.tok_per_sec);

        Ok(SubtaskDispatchResult {
            task_id,
            content: out.content,
            tokens_generated: out.tokens_generated,
            tok_per_sec: out.tok_per_sec,
            model_id: out.model_id,
            completed_by_node_id: local_cfg.node_id.to_string(),
            completed_by_display_name: local_cfg.display_name,
            yield_history,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_subtask_on_remote_worker<F>(
        &self,
        peer_id: &NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        prompt: &str,
        system_prompt: Option<String>,
        model_id: Option<String>,
        on_delta: &mut F,
    ) -> Result<PreemptibleSubtaskStep>
    where
        F: FnMut(&str) + Send,
    {
        let peer_entry = self
            .inner
            .live_peers
            .read()
            .map_err(|_| SymphonyError::Network("peer table lock poisoned".into()))?
            .get(peer_id)
            .cloned()
            .ok_or_else(|| SymphonyError::NotFound(format!("paired peer '{peer_id}'")))?;

        if !peer_entry.online {
            return Err(SymphonyError::Network(format!(
                "worker '{peer_id}' is offline"
            )));
        }

        let local_identity = self.inner.current_identity()?;
        let (client, base_url) =
            build_mtls_http_client(&local_identity, Some(peer_id), peer_entry.endpoint)?;

        let resp = client
            .post(format!("{base_url}/mesh/v1/subtasks/execute"))
            .json(&RemoteSubtaskRequest {
                task_id,
                lease_id,
                prompt: prompt.to_string(),
                system_prompt,
                model_id,
                temperature: Some(0.3),
                messages: Vec::new(),
                tools: Vec::new(),
                thinking_level: None,
            })
            .send()
            .await
            .map_err(|e| SymphonyError::Network(format!("subtask RPC failed: {e}")))?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let raw = resp.text().await.unwrap_or_default();
            return Err(SymphonyError::Network(format!(
                "worker returned HTTP {status}: {raw}"
            )));
        }

        let mut sse_buf = String::new();
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk =
                chunk_res.map_err(|e| SymphonyError::Network(format!("subtask SSE error: {e}")))?;
            sse_buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(idx) = sse_buf.find('\n') {
                let line = sse_buf[..idx].trim().to_string();
                sse_buf.drain(..=idx);
                if let Some(raw_data) = line.strip_prefix("data:") {
                    let payload = raw_data.trim();
                    if payload.is_empty() {
                        continue;
                    }
                    if let Ok(evt) = serde_json::from_str::<RemoteSubtaskSseEvent>(payload) {
                        match evt {
                            RemoteSubtaskSseEvent::Delta { delta } => on_delta(&delta),
                            RemoteSubtaskSseEvent::Completed { payload } => {
                                return Ok(PreemptibleSubtaskStep::Completed(payload));
                            }
                            RemoteSubtaskSseEvent::Yielded { event } => {
                                return Ok(PreemptibleSubtaskStep::Yielded(event));
                            }
                            RemoteSubtaskSseEvent::Error { error } => {
                                return Err(SymphonyError::Inference(error));
                            }
                        }
                    }
                }
            }
        }

        Err(SymphonyError::Network(
            "worker subtask stream closed without terminal event".into(),
        ))
    }

    /// Returns the local node's `OrchestratorEngine` instance.
    pub fn orchestrator(&self) -> OrchestratorEngine {
        self.inner.ensure_orchestrator()
    }

    /// Toggles opt-in `code_exec` capability on this host (`MacBook` / `LinuxLaptop` only) and syncs peers (`PLAN.md` §4.3).
    pub async fn set_code_exec_enabled(&self, enabled: bool) -> Result<bool> {
        let updated = self.inner.runtime.set_code_exec_enabled(enabled)?;
        let _ = self.sync_peers_now().await;
        Ok(updated)
    }

    /// Validates a local folder (or Git repository), registers it as a project in SQLite,
    /// and broadcasts its metadata to all connected mesh peers.
    /// Only orchestrating devices (desktops, laptops, etc.) are allowed to create projects.
    pub async fn register_workspace(
        &self,
        path: &str,
        name_override: Option<String>,
        test_command: Option<String>,
    ) -> Result<RegisteredWorkspace> {
        let cfg = self.inner.runtime.node_config()?;
        if !cfg.platform.can_create_projects() {
            return Err(SymphonyError::Validation(
                "Only orchestrating devices (desktops and laptops) can create projects. Access projects created on your paired orchestrating devices instead.".into(),
            ));
        }

        let trimmed_path = path.trim();
        if trimmed_path.is_empty() {
            return Err(SymphonyError::Validation(
                "project folder path cannot be empty".into(),
            ));
        }
        let candidate = Path::new(trimmed_path);
        if !candidate.exists() {
            return Err(SymphonyError::NotFound(format!(
                "project folder '{}' does not exist",
                candidate.display()
            )));
        }
        if !candidate.is_dir() {
            return Err(SymphonyError::Validation(format!(
                "'{}' is not a directory",
                candidate.display()
            )));
        }

        let canon = candidate.canonicalize()?;
        let (root_path, repo_name, default_branch, suggested_test) =
            match inspect_git_repository(&canon) {
                // Only treat the folder as a Git repository workspace if the user
                // selected the repository root itself. Selecting a subdirectory
                // inside a parent Git repo must stay confined to that subdirectory
                // rather than silently climbing up to the parent repository root.
                Ok(meta) if Path::new(&meta.root_path) == canon.as_path() => (
                    meta.root_path,
                    meta.repo_name,
                    meta.default_branch,
                    meta.suggested_test_command,
                ),
                _ => {
                    let dir_name = canon
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("project")
                        .to_string();
                    let suggested = symphony_exec::detect_default_test_command(&canon);
                    (
                        canon.display().to_string(),
                        dir_name,
                        "main".to_string(),
                        suggested,
                    )
                }
            };

        let final_name = name_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(repo_name);
        let final_test_cmd = test_command
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or(suggested_test);

        let ws = self.inner.runtime.store().register_workspace_with_meta(
            final_name,
            root_path,
            default_branch,
            final_test_cmd,
            Some(cfg.node_id),
            Some(cfg.display_name),
        )?;

        // Explicitly registering a local project folder on a desktop/laptop host
        // opts this node into `code_exec` so agent tools can operate inside it.
        if cfg.platform.supports_code_exec_host() && !self.inner.runtime.code_exec_enabled() {
            let _ = self.inner.runtime.set_code_exec_enabled(true);
        }

        let _ = self.sync_peers_now().await;
        Ok(ws)
    }

    /// Clones a Git repository onto this orchestrating device and registers it as a project.
    /// Rejected on mobile devices.
    pub async fn clone_repository_workspace(
        &self,
        repo_url: &str,
        destination_parent: Option<String>,
        name_override: Option<String>,
    ) -> Result<RegisteredWorkspace> {
        let cfg = self.inner.runtime.node_config()?;
        if !cfg.platform.can_create_projects() {
            return Err(SymphonyError::Validation(
                "Only orchestrating devices (desktops and laptops) can clone repositories to create projects.".into(),
            ));
        }

        let url = repo_url.trim();
        if url.is_empty() {
            return Err(SymphonyError::Validation(
                "repository URL cannot be empty".into(),
            ));
        }
        if url.starts_with('-') {
            return Err(SymphonyError::Validation(
                "invalid repository URL".into(),
            ));
        }

        let derived_folder = name_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| derive_repo_folder_name(url));

        let safe_folder: String = derived_folder
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        let folder_name = if safe_folder.is_empty() || safe_folder == "." || safe_folder == ".." {
            "cloned-project".to_string()
        } else {
            safe_folder
        };

        let parent_dir = match destination_parent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => std::path::PathBuf::from(p),
            None => directories::UserDirs::new()
                .map(|u| u.home_dir().join("SymphonyProjects"))
                .unwrap_or_else(|| self.inner.runtime.paths().data_dir.join("projects")),
        };

        tokio::fs::create_dir_all(&parent_dir).await?;
        let target_dir = parent_dir.join(&folder_name);
        if target_dir.exists() {
            return Err(SymphonyError::Validation(format!(
                "destination '{}' already exists; choose a different folder or select the existing folder directly",
                target_dir.display()
            )));
        }

        let output = tokio::process::Command::new("git")
            .env("GIT_TERMINAL_PROMPT", "0")
            .arg("clone")
            .arg("--")
            .arg(url)
            .arg(&target_dir)
            .output()
            .await
            .map_err(|e| SymphonyError::Exec(format!("failed running git clone: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(SymphonyError::Exec(format!("git clone failed: {detail}")));
        }

        self.register_workspace(&target_dir.display().to_string(), name_override, None)
            .await
    }

    pub async fn remove_workspace(&self, workspace_id: Uuid) -> Result<bool> {
        let removed = self.inner.runtime.store().remove_workspace(workspace_id)?;
        let _ = self.sync_peers_now().await;
        Ok(removed.is_some())
    }

    pub fn list_workspaces(&self) -> Result<Vec<RegisteredWorkspace>> {
        let cfg = self.inner.runtime.node_config()?;
        let mut list = self.inner.runtime.store().list_workspaces()?;
        for ws in &mut list {
            if ws.owner_node_id.is_none() {
                ws.owner_node_id = Some(cfg.node_id.clone());
                ws.owner_display_name = Some(cfg.display_name.clone());
            }
        }
        Ok(list)
    }

    async fn resolve_remote_conductor_peer(&self) -> Result<Option<(NodeId, SocketAddr)>> {
        let overview = self.fleet_overview().await?;
        let Some(elected) = overview.elected_conductor else {
            return Ok(None);
        };
        if elected.is_local {
            return Ok(None);
        }
        let remote_id = NodeId::new(&elected.node_id)?;
        let addr = self
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(&remote_id).filter(|p| p.online).map(|p| p.endpoint));
        Ok(addr.map(|ep| (remote_id, ep)))
    }

    async fn resolve_goal_conductor_peer(&self, goal_id: Uuid) -> Result<Option<(NodeId, SocketAddr)>> {
        let local_cfg = self.inner.runtime.node_config()?;
        if let Some(goal) = self.inner.runtime.store().get_goal(goal_id)? {
            if let Some(cid) = goal.conductor_node_id {
                if cid == local_cfg.node_id {
                    return Ok(None);
                }
                let addr = self
                    .inner
                    .live_peers
                    .read()
                    .ok()
                    .and_then(|g| g.get(&cid).filter(|p| p.online).map(|p| p.endpoint));
                if let Some(ep) = addr {
                    return Ok(Some((cid, ep)));
                }
            }
        }
        self.resolve_remote_conductor_peer().await
    }

    /// Submits an autonomous coding goal from *any* device: executes locally if this node is the elected Conductor,
    /// or forwards over mTLS 1.3 (`POST /mesh/v1/goals/submit`) to the remote Conductor (`PLAN.md` §6.2).
    pub async fn submit_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_remote_conductor_peer().await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/submit"))
                .json(&req)
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("remote Conductor goal submit failed: {e}")))?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Orchestration(format!(
                    "Conductor rejected goal submission: {raw}"
                )));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner.ensure_orchestrator().submit_coding_goal(req).await
    }

    /// Lists autonomous coding goals across local SQLite + elected remote Conductor.
    pub async fn list_coding_goals(&self) -> Result<Vec<Goal>> {
        if let Some((conductor_id, addr)) = self.resolve_remote_conductor_peer().await? {
            if let Ok(ident) = self.inner.current_identity() {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&ident, Some(&conductor_id), addr)
                {
                    if let Ok(resp) = client
                        .get(format!("{base_url}/mesh/v1/goals"))
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await
                    {
                        if let Ok(remote_goals) = resp.json::<Vec<Goal>>().await {
                            for g in &remote_goals {
                                if self.inner.runtime.store().get_goal(g.id)?.is_none()
                                    || self
                                        .inner
                                        .runtime
                                        .store()
                                        .get_goal(g.id)?
                                        .map(|loc| loc.updated_at < g.updated_at)
                                        .unwrap_or(false)
                                {
                                    // Pull fresh bundle for newly updated remote goal!
                                    if let Ok(b_resp) = client
                                        .get(format!("{base_url}/mesh/v1/goals/{}", g.id))
                                        .timeout(Duration::from_secs(3))
                                        .send()
                                        .await
                                    {
                                        if let Ok(bundle) = b_resp.json::<GoalDetailBundle>().await
                                        {
                                            let _ =
                                                self.inner.runtime.store().sync_goal_bundle(&bundle);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        self.inner.runtime.store().list_coding_goals()
    }

    /// Fetches the full `GoalDetailBundle` (Task DAG, leases, runs, messages, TestReport, UnifiedDiff) for `goal_id`.
    pub async fn get_coding_goal_detail(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(goal_id).await? {
            if let Ok(ident) = self.inner.current_identity() {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&ident, Some(&conductor_id), addr)
                {
                    if let Ok(resp) = client
                        .get(format!("{base_url}/mesh/v1/goals/{goal_id}"))
                        .timeout(Duration::from_secs(4))
                        .send()
                        .await
                    {
                        if resp.status().is_success() {
                            if let Ok(bundle) = resp.json::<GoalDetailBundle>().await {
                                let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
                                return Ok(bundle);
                            }
                        }
                    }
                }
            }
        }

        self.inner
            .runtime
            .store()
            .get_goal_bundle(goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("coding goal {goal_id}")))
    }

    pub async fn approve_and_merge_goal(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(goal_id).await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/{goal_id}/merge"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("remote merge RPC failed: {e}")))?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Exec(raw));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner
            .ensure_orchestrator()
            .approve_and_merge(goal_id)
            .await
    }

    pub async fn request_goal_revision(
        &self,
        req: RequestGoalRevision,
    ) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(req.goal_id).await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/{}/revise", req.goal_id))
                .json(&req)
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("remote revise RPC failed: {e}")))?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Orchestration(raw));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner.ensure_orchestrator().request_revision(req).await
    }

    pub async fn discard_coding_goal(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        if let Some((conductor_id, addr)) = self.resolve_goal_conductor_peer(goal_id).await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/{goal_id}/discard"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("remote discard RPC failed: {e}")))?;
            if !resp.status().is_success() {
                let raw = resp.text().await.unwrap_or_default();
                return Err(SymphonyError::Exec(raw));
            }
            let bundle: GoalDetailBundle = resp
                .json()
                .await
                .map_err(|e| SymphonyError::Network(e.to_string()))?;
            let _ = self.inner.runtime.store().sync_goal_bundle(&bundle);
            return Ok(bundle);
        }

        self.inner
            .ensure_orchestrator()
            .discard_goal_worktree(goal_id)
            .await
    }

    pub async fn start_queued_coding_goals(&self) -> Result<usize> {
        if let Some((conductor_id, addr)) = self.resolve_remote_conductor_peer().await? {
            let ident = self.inner.current_identity()?;
            let (client, base_url) = build_mtls_http_client(&ident, Some(&conductor_id), addr)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/goals/run-queued"))
                .json(&serde_json::json!({}))
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format!("remote run-queued RPC failed: {e}")))?;
            if resp.status().is_success() {
                if let Ok(r) = resp.json::<QueuedGoalsRunResponse>().await {
                    return Ok(r.launched_count);
                }
            }
        }
        self.inner.ensure_orchestrator().start_queued_goals().await
    }

    /// Lists active worker delegations across local orchestrator or remote elected Conductor (`PLAN.md` §8.1).
    pub async fn list_active_delegations(&self) -> Vec<ActiveDelegationView> {
        let mut out = self.inner.ensure_orchestrator().list_active_delegations();
        if let Ok(Some((conductor_id, addr))) = self.resolve_remote_conductor_peer().await {
            if let Ok(ident) = self.inner.current_identity() {
                if let Ok((client, base_url)) =
                    build_mtls_http_client(&ident, Some(&conductor_id), addr)
                {
                    if let Ok(resp) = client
                        .get(format!("{base_url}/mesh/v1/orchestrator/delegations"))
                        .timeout(Duration::from_secs(2))
                        .send()
                        .await
                    {
                        if let Ok(remote) = resp.json::<Vec<ActiveDelegationView>>().await {
                            for item in remote {
                                if !out.iter().any(|x| x.task_id == item.task_id) {
                                    out.push(item);
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

enum PreemptibleSubtaskStep {
    Completed(RemoteChatDonePayload),
    Yielded(YieldEvent),
}

fn push_coalesced_live_event(pending: &mut Vec<MeshLiveChatEvent>, evt: MeshLiveChatEvent) {
    if let MeshLiveChatEvent::Delta { goal_id, ref delta } = evt {
        if let Some(MeshLiveChatEvent::Delta {
            goal_id: prev_gid,
            delta: ref mut prev_delta,
        }) = pending.last_mut()
        {
            if *prev_gid == goal_id {
                prev_delta.push_str(delta);
                return;
            }
        }
    }
    pending.push(evt);
}

async fn fanout_live_events_to_peers(inner: &Arc<MeshInner>, events: Vec<MeshLiveChatEvent>) {
    let Ok(identity) = inner.current_identity() else {
        return;
    };
    let peers: Vec<(NodeId, SocketAddr)> = inner
        .live_peers
        .read()
        .map(|g| {
            g.values()
                .filter(|p| p.online)
                .map(|p| (p.node_id.clone(), p.endpoint))
                .collect()
        })
        .unwrap_or_default();

    if peers.is_empty() {
        return;
    }

    let batch = RemoteLiveChatEventsBatch {
        events,
        bundles: Vec::new(),
    };
    tokio::spawn(async move {
        for (pid, addr) in peers {
            if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr) {
                let _ = client
                    .post(format!("{base_url}/mesh/v1/chat/live-events"))
                    .timeout(Duration::from_secs(3))
                    .json(&batch)
                    .send()
                    .await;
            }
        }
    });
}

fn derive_repo_folder_name(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let last_seg = trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("cloned-project");
    let stripped = last_seg.strip_suffix(".git").unwrap_or(last_seg);
    if stripped.is_empty() {
        "cloned-project".to_string()
    } else {
        stripped.to_string()
    }
}

async fn resolve_endpoint_addr(raw: &str) -> Result<SocketAddr> {
    let trimmed = raw
        .trim()
        .strip_prefix("https://")
        .or_else(|| raw.trim().strip_prefix("http://"))
        .unwrap_or(raw.trim())
        .trim_end_matches('/');

    let with_port = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:{DEFAULT_MESH_PORT}")
    };

    if let Ok(sock) = with_port.parse::<SocketAddr>() {
        return Ok(sock);
    }

    let mut addrs = lookup_host(&with_port)
        .await
        .map_err(|e| SymphonyError::Validation(format!("invalid peer endpoint '{raw}': {e}")))?;
    addrs.next().ok_or_else(|| {
        SymphonyError::Validation(format!("could not resolve peer endpoint '{raw}'"))
    })
}

/// Connects via TLS 1.3 to `target_addr` and extracts the server's presented Mesh Root CA fingerprint
/// so manual `ip:port` + 6-digit PIN pairing binds to the server's actual cryptographic identity.
async fn probe_issuer_mesh_fingerprint(target_addr: SocketAddr) -> Result<String> {
    let tls_cfg = build_pairing_tls_client_config(None)?;
    let connector = TlsConnector::from(tls_cfg);
    let tcp = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(target_addr))
        .await
        .map_err(|_| SymphonyError::Pairing(format!("connection to {target_addr} timed out")))?
        .map_err(|e| SymphonyError::Pairing(format!("cannot reach {target_addr}: {e}")))?;
    let sni = ServerName::try_from("localhost")
        .map_err(|_| SymphonyError::Crypto("invalid localhost SNI".into()))?;
    let tls_stream = tokio::time::timeout(Duration::from_secs(4), connector.connect(sni, tcp))
        .await
        .map_err(|_| SymphonyError::Pairing("TLS 1.3 handshake timed out".into()))?
        .map_err(|e| SymphonyError::Pairing(format!("TLS 1.3 handshake failed: {e}")))?;

    let certs = tls_stream
        .get_ref()
        .1
        .peer_certificates()
        .ok_or_else(|| SymphonyError::Pairing("peer presented no TLS certificates".into()))?;
    let ca_der = certs
        .last()
        .ok_or_else(|| SymphonyError::Pairing("peer certificate chain empty".into()))?;
    Ok(sha256_hex(ca_der.as_ref())[..32].to_string())
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};

    use symphony_core::config::{NodeConfig, SymphonyPaths};
    use symphony_core::domain::{LlamaServerSource, ModelCatalogEntry, PlatformTarget};
    use symphony_core::SymphonyStore;

    use super::*;

    async fn spawn_test_mesh_node(
        root: &Path,
        name: &str,
        platform: PlatformTarget,
        llama_bin: Option<std::path::PathBuf>,
    ) -> MeshManager {
        let paths = SymphonyPaths::from_root(root);
        paths.ensure_dirs().unwrap();
        let store = SymphonyStore::open(&paths.db_path).unwrap();
        let mut cfg = NodeConfig::default_for_local_host(name, platform);
        if let Some(bin) = llama_bin {
            cfg.llama_server_source = LlamaServerSource::SystemPreferred {
                explicit_path: Some(bin),
            };
        } else {
            // Ensure test node B has no local llama-server unless explicitly given one.
            cfg.llama_server_source = LlamaServerSource::SymphonyManaged {
                version_tag: "none-installed".into(),
            };
        }
        cfg.save(&paths).unwrap();
        let runtime = LocalInferenceRuntime::new(paths, store, cfg).unwrap();

        let ep_cfg = MeshEndpointConfig {
            bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            service_type: MDNS_SERVICE_TYPE,
            static_peers: Vec::new(),
            enable_mdns: false,
        };
        MeshManager::start(runtime, ep_cfg, true).await.unwrap()
    }

    #[tokio::test]
    async fn unpaired_and_rogue_clients_are_blocked_from_mesh_rpcs() {
        let tmp = tempfile::tempdir().unwrap();
        let host_a = spawn_test_mesh_node(
            &tmp.path().join("host_a"),
            "MacBook Host",
            PlatformTarget::Macos,
            None,
        )
        .await;
        let rogue_b = spawn_test_mesh_node(
            &tmp.path().join("rogue_b"),
            "Unpaired Laptop",
            PlatformTarget::LinuxX86_64,
            None,
        )
        .await;

        // 1. Unpaired TLS 1.3 client (no client cert) must get HTTP 401 Unauthorized on `/mesh/v1/*`.
        let (unauthed_client, base_url) = build_pairing_http_client(
            Some(host_a.mesh_fingerprint()),
            host_a.bound_addr(),
        )
        .unwrap();
        let resp = unauthed_client
            .get(format!("{base_url}/mesh/v1/manifest"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::UNAUTHORIZED);

        let blobs_resp = unauthed_client
            .get(format!("{base_url}/mesh/v1/models/blobs"))
            .send()
            .await
            .unwrap();
        assert_eq!(blobs_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 2. Client presenting a certificate from a *different* Mesh Root CA must fail TLS 1.3 handshake!
        let rogue_id = rogue_b.inner.current_identity().unwrap();
        let host_node_id = host_a.runtime().node_config().unwrap().node_id;
        let (rogue_mtls_client, rogue_url) =
            build_mtls_http_client(&rogue_id, Some(&host_node_id), host_a.bound_addr()).unwrap();
        let rogue_attempt = rogue_mtls_client
            .get(format!("{rogue_url}/mesh/v1/manifest"))
            .send()
            .await;
        assert!(
            rogue_attempt.is_err(),
            "rogue CA client cert must be rejected at TLS 1.3 handshake"
        );

        host_a.shutdown();
        rogue_b.shutdown();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn two_nodes_pair_route_remote_chat_and_pull_gguf_from_lan_peer_cache() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();

        // Create a mock `llama-server` on Node A (MacBook) so Node A has a warm/loadable 14B model,
        // while Node B (Pop!_OS) has ZERO models and NO `llama-server`!
        let mock_bin = tmp.path().join("mock-llama-server.py");
        let script = r#"#!/usr/bin/env python3
import http.server, json, sys
port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for piece in ["Routed ", "across ", "mTLS ", "LAN!"]:
            pkt = {"choices": [{"delta": {"content": piece}}], "timings": {"predicted_n": 4, "predicted_per_second": 62.5}}
            self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
        std::fs::write(&mock_bin, script).unwrap();
        let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&mock_bin, perms).unwrap();

        let gguf_bytes: Vec<u8> = (0..180_000u32).flat_map(|n| n.to_le_bytes()).collect();
        let gguf_sha = sha256_hex(&gguf_bytes);
        let host_gguf_path = tmp.path().join("qwen2.5-coder-14b-q4_k_m.gguf");
        std::fs::write(&host_gguf_path, &gguf_bytes).unwrap();

        let macbook = spawn_test_mesh_node(
            &tmp.path().join("macbook"),
            "MacBook Pro M3",
            PlatformTarget::Macos,
            Some(mock_bin),
        )
        .await;
        let pop_os = spawn_test_mesh_node(
            &tmp.path().join("pop_os"),
            "Pop!_OS Laptop",
            PlatformTarget::LinuxX86_64,
            None,
        )
        .await;

        // Install the GGUF model on MacBook ONLY.
        let imported_on_mac = macbook
            .runtime()
            .import_local_gguf(host_gguf_path, Some("Qwen 2.5 Coder 14B".into()))
            .await
            .unwrap();
        assert_eq!(imported_on_mac.sha256, gguf_sha);

        // 1. MacBook generates a 2-minute QR + 6-digit PIN pairing ticket (verify SVG QR code renders).
        let ticket = macbook.generate_pairing_ticket().await.unwrap();
        assert_eq!(ticket.pin_code.len(), 6);
        assert!(ticket.qr_svg.contains("<svg"));

        // 2. Pop!_OS joins MacBook's mesh using the 6-digit PIN + endpoint!
        let paired_view = pop_os
            .join_mesh(JoinMeshRequest::EndpointPin {
                endpoint: macbook.bound_addr().to_string(),
                pin_code: ticket.pin_code.clone(),
                expected_mesh_fingerprint: None,
            })
            .await
            .expect("PIN pairing succeeds over TLS 1.3");
        assert!(paired_view.online);
        assert_eq!(paired_view.display_name, "MacBook Pro M3");
        assert_eq!(pop_os.mesh_fingerprint(), macbook.mesh_fingerprint());

        // Single-use ticket must reject replay!
        let replay = pop_os
            .join_mesh(JoinMeshRequest::QrUri {
                qr_uri: ticket.qr_uri.clone(),
            })
            .await;
        assert!(replay.is_err(), "consumed pairing ticket cannot be reused");

        // Sync MacBook so both sides see full fleet state + WebSocket RTT.
        macbook.sync_peers_now().await.unwrap();
        pop_os.sync_peers_now().await.unwrap();

        let pop_fleet = pop_os.fleet_overview().await.unwrap();
        let elected = pop_fleet
            .elected_conductor
            .expect("MacBook elected as Conductor");
        assert!(!elected.is_local);
        assert_eq!(elected.display_name, "MacBook Pro M3");

        // 3. Remote Chat Routing: Pop!_OS has NO local model and NO llama-server,
        //    yet creating a chat thread on Pop!_OS and sending a prompt seamlessly streams from MacBook over mTLS 1.3!
        let chat_goal = pop_os
            .runtime()
            .create_chat_session(Some("Cross-LAN Chat".into()))
            .unwrap();
        let mut streamed_deltas = String::new();
        let turn = pop_os
            .send_routed_chat_streaming(
                chat_goal.id,
                "Hello across the mesh!".into(),
                None,
                None,
                |d| streamed_deltas.push_str(d),
            )
            .await
            .expect("remote mTLS chat routing succeeds");

        assert_eq!(streamed_deltas, "Routed across mTLS LAN!");
        assert_eq!(turn.assistant_message.content, "Routed across mTLS LAN!");
        assert_eq!(
            turn.routed_display_name.as_deref(),
            Some("MacBook Pro M3")
        );
        assert_eq!(
            pop_os
                .runtime()
                .list_chat_messages(chat_goal.id)
                .unwrap()
                .len(),
            2
        );

        // 4. LAN Peer Model Cache: Pop!_OS downloads the GGUF model whose upstream URL is completely unreachable
        //    (`http://127.0.0.1:9/offline.gguf`), pulling 100% of bytes from MacBook over mTLS 1.3 (including Range resume!)
        //    and verifying SHA-256!
        let part_path = pop_os
            .runtime()
            .paths()
            .models_dir
            .join("lan-cached-qwen-14b.gguf.part");
        // Seed partial `.part` file (first 64 KB) to verify HTTP Range `206 Partial Content` over mTLS!
        tokio::fs::write(&part_path, &gguf_bytes[..65_536])
            .await
            .unwrap();

        let offline_catalog_entry = ModelCatalogEntry {
            model_id: "lan-cached-qwen-14b".into(),
            display_name: "LAN Cached Qwen 14B".into(),
            quantization: "Q4_K_M".into(),
            param_billions: 14,
            size_bytes: gguf_bytes.len() as u64,
            sha256: gguf_sha.clone(),
            recommended_context: 16_384,
            download_url: "http://127.0.0.1:9/unreachable-internet.gguf".into(),
            resident_size_bytes: None,
            primary_filename: None,
            extra_shards: Vec::new(),
            mmproj: None,
            supports_vision: false,
            supports_audio: false,
        };

        assert_eq!(
            pop_os
                .runtime()
                .downloader()
                .peers_having_sha256(&gguf_sha),
            vec!["MacBook Pro M3".to_string()]
        );

        let lan_installed = pop_os
            .runtime()
            .downloader()
            .download_blocking(offline_catalog_entry)
            .await
            .expect("GGUF pulled from MacBook over LAN Peer Model Cache");

        assert_eq!(lan_installed.sha256, gguf_sha);
        assert_eq!(lan_installed.size_bytes, gguf_bytes.len() as u64);
        assert!(lan_installed
            .source_url
            .as_deref()
            .unwrap_or_default()
            .starts_with("symphony-lan://"));

        // 5. Verify unpairing/revoking Pop!_OS on MacBook immediately blocks further mTLS RPCs!
        let pop_node_id = pop_os.runtime().node_config().unwrap().node_id;
        assert!(macbook.remove_paired_peer(pop_node_id.as_str()).unwrap());
        assert!(pop_os
            .probe_single_peer(
                &pop_os.inner.current_identity().unwrap(),
                Some(&macbook.runtime().node_config().unwrap().node_id),
                macbook.bound_addr(),
                &pop_os.inner.build_local_announcement().await.unwrap(),
            )
            .await
            .is_err());

        let _ = macbook.runtime().unload_model().await;
        macbook.shutdown();
        pop_os.shutdown();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn linux_x86_worker_joins_idle_serves_subtask_and_yields_under_500ms_on_game_start() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;
        use symphony_core::domain::{PowerTelemetry, ThermalStatus, YieldReason};
        use symphony_idle::{create_platform_idle_monitor, HostActivitySnapshot};

        let tmp = tempfile::tempdir().unwrap();

        // Slow-streaming mock `llama-server` for Steam Deck (streams 8 chunks spaced 120ms apart so a game launch interrupts mid-generation)
        let deck_bin = tmp.path().join("mock-deck-vulkan-llama.py");
        let deck_script = r#"#!/usr/bin/env python3
import http.server, json, sys, time
port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        try:
            for i in range(1, 10):
                pkt = {"choices": [{"delta": {"content": f"deck_chunk_{i} "}}]}
                self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
                self.wfile.flush()
                time.sleep(0.12)
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
        except BrokenPipeError:
            pass

http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
        std::fs::write(&deck_bin, deck_script).unwrap();
        let mut perms = std::fs::metadata(&deck_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&deck_bin, perms).unwrap();

        // Fast mock `llama-server` for MacBook Conductor (picks up re-queued subtask immediately after Steam Deck yields)
        let mac_bin = tmp.path().join("mock-mac-metal-llama.py");
        let mac_script = r#"#!/usr/bin/env python3
import http.server, json, sys
port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        _ = self.rfile.read(length)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for piece in ["Completed ", "on ", "MacBook ", "after ", "Deck ", "yield!"]:
            pkt = {"choices": [{"delta": {"content": piece}}]}
            self.wfile.write(f"data: {json.dumps(pkt)}\n\n".encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()

http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
        std::fs::write(&mac_bin, mac_script).unwrap();
        let mut mac_perms = std::fs::metadata(&mac_bin).unwrap().permissions();
        mac_perms.set_mode(0o755);
        std::fs::set_permissions(&mac_bin, mac_perms).unwrap();

        // Build MacBook Conductor
        let macbook = spawn_test_mesh_node(
            &tmp.path().join("macbook_c"),
            "MacBook Conductor",
            PlatformTarget::Macos,
            Some(mac_bin),
        )
        .await;
        let mac_gguf = tmp.path().join("qwen2.5-coder-32b.gguf");
        std::fs::write(&mac_gguf, b"GGUF-mac-32b").unwrap();
        macbook
            .runtime()
            .import_local_gguf(mac_gguf, Some("Qwen 32B".into()))
            .await
            .unwrap();

        // Build Linux (x86_64) worker with `game_guard` enabled and 30ms fast preemption poll interval!
        let deck_paths = SymphonyPaths::from_root(tmp.path().join("linux_x86_worker"));
        deck_paths.ensure_dirs().unwrap();
        let deck_store = SymphonyStore::open(&deck_paths.db_path).unwrap();
        let mut deck_cfg =
            NodeConfig::default_for_local_host("Linux (x86_64) Worker", PlatformTarget::LinuxX86_64);
        deck_cfg.llama_server_source = LlamaServerSource::SystemPreferred {
            explicit_path: Some(deck_bin),
        };
        deck_cfg.save(&deck_paths).unwrap();

        let deck_monitor = create_platform_idle_monitor();
        // Start with user actively playing / navigating Steam UI -> `ACTIVE_USER`
        deck_monitor.set_memory_override(Some(HostActivitySnapshot {
            user_idle_secs: 5,
            screen_interactive: true,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(9_400),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 98,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(34.0),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));

        let deck_runtime = LocalInferenceRuntime::with_idle_monitor(
            deck_paths,
            deck_store,
            deck_cfg,
            deck_monitor.clone(),
            Duration::from_millis(30),
        )
        .unwrap();
        let deck_gguf = tmp.path().join("qwen2.5-coder-7b.gguf");
        std::fs::write(&deck_gguf, b"GGUF-deck-7b").unwrap();
        deck_runtime
            .import_local_gguf(deck_gguf, Some("Qwen 7B Vulkan".into()))
            .await
            .unwrap();

        let steam_deck = MeshManager::start(
            deck_runtime.clone(),
            MeshEndpointConfig {
                bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                service_type: MDNS_SERVICE_TYPE,
                static_peers: Vec::new(),
                enable_mdns: false,
            },
            true,
        )
        .await
        .unwrap();

        // Pair Steam Deck <-> MacBook Conductor
        let ticket = macbook.generate_pairing_ticket().await.unwrap();
        steam_deck
            .join_mesh(JoinMeshRequest::QrUri {
                qr_uri: ticket.qr_uri,
            })
            .await
            .unwrap();
        macbook.sync_peers_now().await.unwrap();

        assert_eq!(
            deck_runtime.idle_status().state,
            NodeLifecycleState::ActiveUser
        );

        // 1. Steam Deck sits docked & idle for 6 minutes -> auto-warms 7B model (`MODEL_WARM`) and announces to MacBook!
        deck_monitor.set_memory_override(Some(HostActivitySnapshot {
            user_idle_secs: 360,
            screen_interactive: false,
            active_game_detected: false,
            active_game_label: None,
            memory_pressure: false,
            free_mem_mb: Some(9_400),
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: Some(33.5),
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
        }));

        let warm_deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < warm_deadline {
            if deck_runtime.idle_status().state == NodeLifecycleState::ModelWarm {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert_eq!(
            deck_runtime.idle_status().state,
            NodeLifecycleState::ModelWarm
        );
        assert_eq!(
            deck_runtime.supervisor().status().await.state,
            SupervisorState::Ready
        );
        steam_deck.sync_peers_now().await.unwrap();
        macbook.sync_peers_now().await.unwrap();

        // 2. MacBook Conductor dispatches Subtask A; once Steam Deck streams its first chunk, launch Cyberpunk (`AppId=1091500`)!
        let deck_monitor_for_wake = deck_monitor.clone();
        let mut saw_deck_chunk = false;
        let mut game_launched_at: Option<Instant> = None;

        let result = macbook
            .dispatch_inference_subtask(
                SubtaskDispatchRequest {
                    prompt: "Draft OAuth refresh token unit tests".into(),
                    system_prompt: None,
                    model_id: None,
                    preferred_worker_id: None,
                },
                |delta| {
                    if delta.starts_with("deck_chunk_") && !saw_deck_chunk {
                        saw_deck_chunk = true;
                        game_launched_at = Some(Instant::now());
                        deck_monitor_for_wake.set_memory_override(Some(HostActivitySnapshot {
                            user_idle_secs: 0,
                            screen_interactive: true,
                            active_game_detected: true,
                            active_game_label: Some("Steam AppId 1091500".into()),
                            memory_pressure: false,
                            free_mem_mb: Some(9_400),
                            power: PowerTelemetry {
                                on_ac: true,
                                battery_pct: 100,
                                thermal: ThermalStatus::Nominal,
                                battery_temp_c: Some(36.0),
                                silicon_temp_c: None,
                                gpu_temp_c: None,
                            },
                        }));
                    }
                },
            )
            .await
            .expect("Conductor seamlessly re-queues and finishes subtask after Steam Deck yields");

        assert!(saw_deck_chunk, "Steam Deck served initial tokens while idle");
        assert!(game_launched_at.is_some());
        assert_eq!(result.yield_history.len(), 1);

        let yield_ev = &result.yield_history[0];
        assert_eq!(yield_ev.reason, YieldReason::GameStarted);
        assert!(
            yield_ev.abort_latency_ms < 500,
            "Steam Deck abort/unload took {}ms (must be <500ms)",
            yield_ev.abort_latency_ms
        );
        assert!(yield_ev
            .partial_output
            .as_deref()
            .unwrap_or("")
            .contains("deck_chunk_1"));

        // Verify Steam Deck immediately unloaded VRAM/RAM (`SupervisorState::Stopped`) and returned to `ACTIVE_USER`!
        assert_eq!(
            deck_runtime.supervisor().status().await.state,
            SupervisorState::Stopped
        );
        assert_eq!(
            deck_runtime.idle_status().state,
            NodeLifecycleState::ActiveUser
        );

        // Verify MacBook Conductor picked up the re-queued subtask and completed it!
        assert_eq!(result.completed_by_display_name, "MacBook Conductor");
        assert_eq!(
            result.content,
            "Completed on MacBook after Deck yield!"
        );

        let _ = macbook.runtime().unload_model().await;
        let _ = deck_runtime.unload_model().await;
        macbook.shutdown();
        steam_deck.shutdown();
    }

    #[tokio::test]
    async fn projects_sync_across_paired_devices_including_same_path_and_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let proj_a_dir = tmp.path().join("project-alpha");
        let proj_b_dir = tmp.path().join("project-beta");
        std::fs::create_dir_all(&proj_a_dir).unwrap();
        std::fs::create_dir_all(&proj_b_dir).unwrap();

        let macbook = spawn_test_mesh_node(
            &tmp.path().join("macbook"),
            "MacBook Pro",
            PlatformTarget::Macos,
            None,
        )
        .await;
        let android = spawn_test_mesh_node(
            &tmp.path().join("android"),
            "Android Phone",
            PlatformTarget::Android,
            None,
        )
        .await;
        let linux_pc = spawn_test_mesh_node(
            &tmp.path().join("linux"),
            "Linux Desktop",
            PlatformTarget::LinuxX86_64,
            None,
        )
        .await;

        // 1. Register project-alpha on MacBook BEFORE pairing Android.
        let alpha = macbook
            .register_workspace(&proj_a_dir.display().to_string(), Some("Alpha".into()), None)
            .await
            .unwrap();

        // 2. Pair Android and Linux Desktop with MacBook.
        let ticket_android = macbook.generate_pairing_ticket().await.unwrap();
        android
            .join_mesh(JoinMeshRequest::EndpointPin {
                endpoint: format!("127.0.0.1:{}", macbook.mesh_port()),
                pin_code: ticket_android.pin_code,
                expected_mesh_fingerprint: Some(ticket_android.mesh_fingerprint),
            })
            .await
            .unwrap();

        let ticket_linux = macbook.generate_pairing_ticket().await.unwrap();
        linux_pc
            .join_mesh(JoinMeshRequest::EndpointPin {
                endpoint: format!("127.0.0.1:{}", macbook.mesh_port()),
                pin_code: ticket_linux.pin_code,
                expected_mesh_fingerprint: Some(ticket_linux.mesh_fingerprint),
            })
            .await
            .unwrap();

        // Android immediately sees Alpha after pairing.
        let android_ws = android.list_workspaces().unwrap();
        assert!(
            android_ws.iter().any(|w| w.id == alpha.id && w.name == "Alpha"),
            "Android should receive MacBook's project immediately on pairing, got: {android_ws:?}"
        );

        // 3. Register project-beta on MacBook after pairing -> syncs to Android.
        let beta = macbook
            .register_workspace(&proj_b_dir.display().to_string(), Some("Beta".into()), None)
            .await
            .unwrap();
        macbook.sync_peers_now().await.unwrap();
        android.sync_peers_now().await.unwrap();

        let android_ws = android.list_workspaces().unwrap();
        assert!(android_ws.iter().any(|w| w.id == alpha.id));
        assert!(android_ws.iter().any(|w| w.id == beta.id));

        // 4. Register the EXACT SAME folder path on Linux Desktop -> both MacBook and Linux keep both projects!
        let linux_alpha = linux_pc
            .register_workspace(&proj_a_dir.display().to_string(), Some("Linux Alpha".into()), None)
            .await
            .unwrap();
        linux_pc.sync_peers_now().await.unwrap();
        macbook.sync_peers_now().await.unwrap();

        let mac_ws = macbook.list_workspaces().unwrap();
        let linux_ws = linux_pc.list_workspaces().unwrap();
        assert!(
            mac_ws.iter().any(|w| w.id == alpha.id) && mac_ws.iter().any(|w| w.id == linux_alpha.id),
            "MacBook must keep both its own and Linux's same-path projects, got: {mac_ws:?}"
        );
        assert!(
            linux_ws.iter().any(|w| w.id == alpha.id) && linux_ws.iter().any(|w| w.id == linux_alpha.id),
            "Linux must keep both its own and MacBook's same-path projects, got: {linux_ws:?}"
        );

        // 5. Remove Alpha on MacBook -> deletion propagates to Android and is NOT resurrected on MacBook!
        assert!(macbook.remove_workspace(alpha.id).await.unwrap());
        macbook.sync_peers_now().await.unwrap();
        android.sync_peers_now().await.unwrap();
        macbook.sync_peers_now().await.unwrap();

        let mac_ws_after = macbook.list_workspaces().unwrap();
        let android_ws_after = android.list_workspaces().unwrap();
        assert!(
            !mac_ws_after.iter().any(|w| w.id == alpha.id),
            "Removed project must not be resurrected on owner MacBook, got: {mac_ws_after:?}"
        );
        assert!(
            !android_ws_after.iter().any(|w| w.id == alpha.id),
            "Removed project must be pruned from paired Android, got: {android_ws_after:?}"
        );
        assert!(
            android_ws_after.iter().any(|w| w.id == beta.id),
            "Unremoved project Beta must remain on Android"
        );

        // 6. Remove MacBook's last/only remaining project (Beta) -> zero MacBook projects locally & on Android.
        assert!(macbook.remove_workspace(beta.id).await.unwrap());
        macbook.sync_peers_now().await.unwrap();
        android.sync_peers_now().await.unwrap();

        let mac_ws_after_last = macbook.list_workspaces().unwrap();
        let android_ws_after_last = android.list_workspaces().unwrap();
        assert!(
            !mac_ws_after_last.iter().any(|w| w.id == beta.id),
            "Last local project must stay deleted on owner MacBook, got: {mac_ws_after_last:?}"
        );
        assert!(
            !android_ws_after_last.iter().any(|w| w.id == beta.id),
            "Deleting owner's last project must prune it on Android, got: {android_ws_after_last:?}"
        );

        // 7. Unpairing Linux Desktop on MacBook immediately prunes Linux's synced project so none are orphaned.
        let linux_node_id = linux_alpha
            .owner_node_id
            .as_ref()
            .expect("linux workspace owner_node_id")
            .to_string();
        assert!(macbook.remove_paired_peer(&linux_node_id).unwrap());
        let mac_ws_after_unpair = macbook.list_workspaces().unwrap();
        assert!(
            mac_ws_after_unpair.is_empty(),
            "Unpairing peer must prune its synced projects, got: {mac_ws_after_unpair:?}"
        );

        macbook.shutdown();
        android.shutdown();
        linux_pc.shutdown();
    }

    #[tokio::test]
    async fn registering_subfolder_inside_git_repo_stays_confined_to_subfolder() {
        let dir = tempfile::tempdir().unwrap();
        let node = spawn_test_mesh_node(
            &dir.path().join("mac"),
            "MacBook",
            PlatformTarget::Macos,
            None,
        )
        .await;

        let parent_repo = dir.path().join("parent-repo");
        let subfolder = parent_repo.join("playground");
        std::fs::create_dir_all(&subfolder).unwrap();
        std::fs::write(parent_repo.join("secret.txt"), "top-level repo file\n").unwrap();
        std::fs::write(subfolder.join("index.html"), "<h1>Playground</h1>\n").unwrap();

        assert!(std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&parent_repo)
            .status()
            .unwrap()
            .success());

        let ws = node
            .register_workspace(&subfolder.display().to_string(), None, None)
            .await
            .unwrap();

        let canon_sub = subfolder.canonicalize().unwrap();
        assert_eq!(ws.name, "playground");
        assert_eq!(ws.root_path, canon_sub.display().to_string());
        assert!(
            node.inner.runtime.code_exec_enabled(),
            "registering a local workspace on a desktop host should enable code_exec"
        );

        node.shutdown();
    }

    #[tokio::test]
    async fn android_agent_chat_routes_to_workspace_owner_streams_tools_and_syncs_all_peers() {
        let tmp = tempfile::tempdir().unwrap();
        let proj_dir = tmp.path().join("demo-project");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(proj_dir.join("hello.txt"), "symphony_sync_verified_42\n").unwrap();

        // Mock llama-server on Desktop that emits a native `read_file` tool call on turn 1
        // and reads the tool output to produce the final answer on turn 2.
        let mock_bin = tmp.path().join("mock-agent-llama");
        let script = r#"#!/usr/bin/env python3
import http.server, json, sys
port = 8080
args = sys.argv[1:]
for i, a in enumerate(args):
    if a == "--port" and i + 1 < len(args):
        port = int(args[i + 1])

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"status":"ok"}')
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length).decode("utf-8"))
        msgs = body.get("messages", [])
        sys_text = " ".join(m.get("content", "") or "" for m in msgs if m.get("role") == "system")
        has_tool_result = any(m.get("role") == "tool" for m in msgs)

        if "Generate a concise 3 to 6 word title" in sys_text:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            chunk = {"choices": [{"delta": {"content": "Inspect Hello File"}}]}
            self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")
            return

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        if not has_tool_result:
            # Turn 1: stream brief prose + request `read_file` tool on hello.txt
            c1 = {"choices": [{"delta": {"content": "Checking hello.txt... "}}]}
            c2 = {"choices": [{"delta": {"tool_calls": [{
                "index": 0,
                "id": "call_read_hello",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"hello.txt\"}"}
            }]}}]}
            self.wfile.write(f"data: {json.dumps(c1)}\n\n".encode())
            self.wfile.write(f"data: {json.dumps(c2)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")
        else:
            tool_out = " ".join(m.get("content", "") or "" for m in msgs if m.get("role") == "tool")
            marker = "symphony_sync_verified_42" if "symphony_sync_verified_42" in tool_out else "missing"
            c1 = {"choices": [{"delta": {"content": f"File contains: {marker}"}}]}
            self.wfile.write(f"data: {json.dumps(c1)}\n\n".encode())
            self.wfile.write(b"data: [DONE]\n\n")

http.server.ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
"#;
        std::fs::write(&mock_bin, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&mock_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&mock_bin, perms).unwrap();
        }

        let desktop = spawn_test_mesh_node(
            &tmp.path().join("desktop"),
            "MacBook Pro",
            PlatformTarget::Macos,
            Some(mock_bin),
        )
        .await;
        let gguf = tmp.path().join("qwen-desktop-9b.gguf");
        std::fs::write(&gguf, b"GGUF-desktop-9b").unwrap();
        desktop
            .runtime()
            .import_local_gguf(gguf, Some("Qwen 9B Desktop".into()))
            .await
            .unwrap();

        let ws = desktop
            .register_workspace(&proj_dir.display().to_string(), Some("Demo".into()), None)
            .await
            .unwrap();

        // Android node has NO real local inference binary (mimicking production APK without native llama.cpp)
        let android = spawn_test_mesh_node(
            &tmp.path().join("android"),
            "Android Phone",
            PlatformTarget::Android,
            None,
        )
        .await;

        // Third passive observer device (Linux Laptop) watching Orchestrate
        let observer = spawn_test_mesh_node(
            &tmp.path().join("observer"),
            "Linux Laptop",
            PlatformTarget::LinuxX86_64,
            None,
        )
        .await;

        // Pair both Android and Observer with Desktop
        let t_android = desktop.generate_pairing_ticket().await.unwrap();
        android
            .join_mesh(JoinMeshRequest::EndpointPin {
                endpoint: format!("127.0.0.1:{}", desktop.mesh_port()),
                pin_code: t_android.pin_code,
                expected_mesh_fingerprint: Some(t_android.mesh_fingerprint),
            })
            .await
            .unwrap();

        let t_obs = desktop.generate_pairing_ticket().await.unwrap();
        observer
            .join_mesh(JoinMeshRequest::EndpointPin {
                endpoint: format!("127.0.0.1:{}", desktop.mesh_port()),
                pin_code: t_obs.pin_code,
                expected_mesh_fingerprint: Some(t_obs.mesh_fingerprint),
            })
            .await
            .unwrap();

        desktop.sync_peers_now().await.unwrap();
        android.sync_peers_now().await.unwrap();
        observer.sync_peers_now().await.unwrap();

        // Subscribe to live events on BOTH Android (initiator) and Observer (passive viewer)
        let mut android_rx = android.subscribe_live_chat_events();
        let mut observer_rx = observer.subscribe_live_chat_events();

        let desktop_node_id = desktop.runtime().node_config().unwrap().node_id.to_string();

        // Android creates a new chat inside Desktop's synced workspace and sends an Agent-mode prompt
        // passing a stale local model hint that Desktop does NOT have!
        let session = android
            .create_chat_session(Some(ws.id), Some("New Chat".into()))
            .await
            .unwrap();

        let turn = android
            .send_chat_turn(
                SendChatTurnRequest {
                    goal_id: session.id,
                    content: "Read hello.txt and tell me what is inside".into(),
                    attachments: Vec::new(),
                    model_id: Some("stale-android-2b-model".into()),
                    target_node_id: Some(desktop_node_id.clone()),
                    agent_mode: Some("agent".into()),
                    thinking_level: None,
                },
                None,
                None,
            )
            .await
            .expect("Android agent turn should route to Desktop and complete");

        assert_eq!(turn.routed_node_id.as_deref(), Some(desktop_node_id.as_str()));
        assert!(
            turn.assistant_message
                .content
                .contains("symphony_sync_verified_42"),
            "Expected Desktop tool execution result in reply, got: {}",
            turn.assistant_message.content
        );

        // Collect live events received on Android
        let mut android_events = Vec::new();
        while let Ok(ev) = android_rx.try_recv() {
            if ev.goal_id() == session.id {
                android_events.push(ev);
            }
        }
        assert!(
            android_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolStart { tool_name, .. } if tool_name == "read_file")),
            "Android must receive live ToolStart for read_file, got: {android_events:?}"
        );
        assert!(
            android_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolEnd { tool_name, success: true, .. } if tool_name == "read_file")),
            "Android must receive live ToolEnd for read_file, got: {android_events:?}"
        );
        assert!(
            android_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::Delta { delta, .. } if delta.contains("symphony_sync_verified_42"))),
            "Android must receive live streamed output deltas, got: {android_events:?}"
        );

        // Verify Android SQLite DB immediately has both messages AND tool invocation records
        let android_tools = android
            .runtime()
            .store()
            .list_tool_invocations_for_goal(session.id)
            .unwrap();
        assert!(
            android_tools
                .iter()
                .any(|t| t.tool_name == "read_file" && t.success && t.output_preview.contains("symphony_sync_verified_42")),
            "Android SQLite must contain synced tool invocations, got: {android_tools:?}"
        );

        // Verify passive Linux Observer ALSO received live events in real time via mesh fanout!
        let mut observer_events = Vec::new();
        let obs_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < obs_deadline {
            match tokio::time::timeout(Duration::from_millis(200), observer_rx.recv()).await {
                Ok(Ok(ev)) if ev.goal_id() == session.id => {
                    let is_done = matches!(ev, MeshLiveChatEvent::TurnFinished { .. });
                    observer_events.push(ev);
                    if is_done {
                        break;
                    }
                }
                _ => {
                    if observer_events
                        .iter()
                        .any(|e| matches!(e, MeshLiveChatEvent::TurnFinished { .. }))
                    {
                        break;
                    }
                }
            }
        }
        assert!(
            observer_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolStart { tool_name, .. } if tool_name == "read_file")),
            "Passive Observer must receive live ToolStart via mesh sync, got: {observer_events:?}"
        );
        assert!(
            observer_events
                .iter()
                .any(|e| matches!(e, MeshLiveChatEvent::ToolEnd { tool_name, success: true, .. } if tool_name == "read_file")),
            "Passive Observer must receive live ToolEnd via mesh sync, got: {observer_events:?}"
        );

        // Verify explicit `"local"` on Android without native inference returns a clear error (never stub text)
        let local_err = android
            .send_chat_turn(
                SendChatTurnRequest {
                    goal_id: session.id,
                    content: "Hello local".into(),
                    attachments: Vec::new(),
                    model_id: None,
                    target_node_id: Some("local".into()),
                    agent_mode: Some("agent".into()),
                    thinking_level: None,
                },
                None,
                None,
            )
            .await;
        assert!(
            local_err.is_err(),
            "Explicit local execution on Android without native llama.cpp must error instead of emitting stub text"
        );

        // Verify Auto mode on Android (with workspace + stale local model hint) also routes cleanly to Desktop!
        let auto_turn = android
            .send_chat_turn(
                SendChatTurnRequest {
                    goal_id: session.id,
                    content: "Check hello.txt again".into(),
                    attachments: Vec::new(),
                    model_id: Some("stale-android-2b-model".into()),
                    target_node_id: None,
                    agent_mode: Some("agent".into()),
                    thinking_level: None,
                },
                None,
                None,
            )
            .await
            .expect("Auto mode on Android should route cleanly to Desktop");
        assert_eq!(
            auto_turn.routed_node_id.as_deref(),
            Some(desktop_node_id.as_str())
        );

        let _ = desktop.runtime().unload_model().await;
        desktop.shutdown();
        android.shutdown();
        observer.shutdown();
    }

    #[tokio::test]
    async fn reconcile_peer_live_streams_prunes_finished_remote_streams() {
        let dir = tempfile::tempdir().unwrap();
        let mesh = spawn_test_mesh_node(
            &dir.path().join("observer"),
            "Observer",
            PlatformTarget::Macos,
            None,
        )
        .await;
        let mut rx = mesh.subscribe_live_chat_events();

        let peer_id = NodeId::new("node_remote_peer_1").unwrap();
        let goal_id = Uuid::new_v4();
        let snap = ActiveChatStreamSnapshot {
            goal_id,
            origin_node_id: peer_id.to_string(),
            started_at: Utc::now(),
            events: Vec::new(),
        };

        mesh.inner
            .reconcile_peer_live_streams(&peer_id, vec![snap]);
        assert_eq!(mesh.list_active_chat_streams().len(), 1);
        assert_eq!(mesh.list_active_chat_streams()[0].goal_id, goal_id);

        // Drain the TurnStarted emitted by reconciliation.
        let started_evt = rx.try_recv().expect("expected TurnStarted");
        assert!(matches!(
            started_evt,
            MeshLiveChatEvent::TurnStarted { goal_id: gid, .. } if gid == goal_id
        ));

        // Peer announces no active streams: stale stream must be pruned and TurnFinished emitted.
        mesh.inner.reconcile_peer_live_streams(&peer_id, Vec::new());
        assert!(mesh.list_active_chat_streams().is_empty());
        let finished_evt = rx.try_recv().expect("expected TurnFinished on prune");
        assert!(matches!(
            finished_evt,
            MeshLiveChatEvent::TurnFinished { goal_id: gid, error: None } if gid == goal_id
        ));

        mesh.shutdown();
    }

    #[tokio::test]
    async fn pre_cancelled_agent_turn_exits_immediately_before_model_loading() {
        let dir = tempfile::tempdir().unwrap();
        let ws_dir = dir.path().join("ws");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let mesh = spawn_test_mesh_node(
            &dir.path().join("host"),
            "Host",
            PlatformTarget::Macos,
            None,
        )
        .await;

        let ws = mesh
            .register_workspace(&ws_dir.to_string_lossy(), Some("TestWS".to_string()), None)
            .await
            .unwrap();
        let goal = mesh
            .create_chat_session(Some(ws.id), Some("Cancel Test".into()))
            .await
            .unwrap();

        let token = CancellationToken::new();
        token.cancel();

        let mcp = mesh.mcp_manager().clone();
        let err = crate::agent_chat::run_workspace_agent_turn_on_node(
            &mesh,
            &mcp,
            goal.id,
            ws,
            "Hello agent".into(),
            Vec::new(),
            None,
            None,
            None,
            false,
            None,
            None,
            Some(token),
        )
        .await
        .expect_err("pre-cancelled agent turn should abort immediately");
        assert!(
            err.to_string().contains("generation cancelled"),
            "unexpected error: {err}"
        );

        mesh.shutdown();
    }
}
