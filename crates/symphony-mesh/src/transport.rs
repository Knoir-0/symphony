use std::convert::Infallible;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperAutoBuilder;
use rustls::pki_types::ServerName;
use rustls::ServerConfig;
use serde::{Deserialize, Serialize};
use symphony_core::crypto::{
    build_pairing_tls_client_config, extract_node_id_from_cert_der, verify_signed_manifest,
    NodeIdentity,
};
use symphony_core::domain::{
    parse_external_model_id, ActiveAutomationRunSnapshot, AutomationRun, AutomationSyncBundle,
    AutomationSyncDigest, AutomationTriggerSource, ChatAttachmentInput, CheckpointDiffResponse,
    CustomCatalogEntry, GoalDetailBundle, NodeCapability, NodeId, NodeLifecycleState,
    PlatformTarget, RegisteredWorkspace, SharedExternalProvider, ThinkingLevel,
    UndoCheckpointResult, UndoCheckpointScope, WorkspaceMemorySyncBundle,
    WorkspaceMemorySyncDigest,
};
use symphony_core::permissions::{
    PermissionApproval, PermissionApprovalStatus, PermissionSyncBundle, PermissionSyncDigest,
    TrustProfile,
};
use symphony_core::protocol::{MeshRpcMessage, SignedCapabilityManifest, YieldEvent};
use symphony_core::{Result, SymphonyError};
use symphony_inference::{
    AgentChatMessage, ChatCompletionOptions, ChatMessageInput, PreemptibleCompletionOutcome,
    PreemptibleToolCompletionOutcome, ToolCallRequest, DEFAULT_SYSTEM_PROMPT,
};
use symphony_orchestrator::ActiveDelegationView;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::Message as ClientWsMessage;
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::orchestrator_bridge::{
    execute_local_exec_rpc, RemoteExecRpcRequest, RemoteExecRpcResponse,
};
use crate::pairing::{PairJoinRequest, PairJoinResponse, PairingTicketWithQr};
use crate::MeshInner;

/// Verified peer identity extracted from the client's X.509 certificate after a TLS 1.3 handshake.
#[derive(Debug, Clone)]
pub struct AuthenticatedPeer {
    pub node_id: NodeId,
    pub cert_sha256: String,
    pub remote_addr: SocketAddr,
}

/// Raw TCP remote socket address injected into every request's extensions.
#[derive(Debug, Clone, Copy)]
pub struct PeerSocketAddr(pub SocketAddr);

/// Metadata for a locally verified GGUF model available via LAN Peer Model Cache (`PLAN.md` §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanCachedModelBlob {
    pub sha256: String,
    pub model_id: String,
    pub display_name: String,
    pub size_bytes: u64,
    pub quantization: String,
    pub param_billions: u16,
}

/// Lightweight summary of a chat/goal exchanged during peer sync so all chats
/// replicate automatically across the entire connected network of devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSyncDigest {
    pub goal_id: Uuid,
    pub updated_at: chrono::DateTime<Utc>,
    pub message_count: usize,
    #[serde(default)]
    pub last_read_at: Option<chrono::DateTime<Utc>>,
}

/// Single chat read-state entry replicated across peers over `/mesh/v1/goals/read-state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalReadStateEntry {
    pub goal_id: Uuid,
    pub last_read_at: chrono::DateTime<Utc>,
}

/// Batched chat read-state update pushed to peers over mTLS 1.3 (`POST /mesh/v1/goals/read-state`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GoalReadStateSyncPayload {
    pub entries: Vec<GoalReadStateEntry>,
}

/// Full peer announcement exchanged over authenticated mTLS 1.3 `/mesh/v1/announce`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeAnnouncementBundle {
    pub signed_manifest: SignedCapabilityManifest,
    pub platform: PlatformTarget,
    pub mesh_port: u16,
    pub is_ca_issuer: bool,
    pub cached_models: Vec<LanCachedModelBlob>,
    #[serde(default)]
    pub workspaces: Vec<RegisteredWorkspace>,
    #[serde(default)]
    pub chat_digests: Vec<ChatSyncDigest>,
    #[serde(default)]
    pub deleted_goal_ids: Vec<Uuid>,
    #[serde(default)]
    pub active_chat_streams: Vec<ActiveChatStreamSnapshot>,
    #[serde(default)]
    pub automation_digests: Vec<AutomationSyncDigest>,
    #[serde(default)]
    pub deleted_automation_ids: Vec<Uuid>,
    #[serde(default)]
    pub active_automation_runs: Vec<ActiveAutomationRunSnapshot>,
    #[serde(default)]
    pub custom_catalog_entries: Vec<CustomCatalogEntry>,
    #[serde(default)]
    pub workspace_memory_digests: Vec<WorkspaceMemorySyncDigest>,
    #[serde(default)]
    pub permission_digests: Vec<PermissionSyncDigest>,
    #[serde(default)]
    pub granted_sync_scope: symphony_core::domain::PeerSyncScope,
    #[serde(default)]
    pub shared_external_providers: Vec<SharedExternalProvider>,
}

/// Request payload sent to `POST /mesh/v1/pair/delegate-ticket`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DelegateTicketRequest {
    #[serde(default)]
    pub sync_scope: symphony_core::domain::PeerSyncScope,
}

/// Payload used to push a peer's live active automation runs immediately to connected peers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteActiveAutomationRunsPayload {
    #[serde(default)]
    pub runs: Vec<ActiveAutomationRunSnapshot>,
}

/// Response returned by `POST /mesh/v1/automations/:automation_id/cancel`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteAutomationCancelResponse {
    pub cancelled: bool,
}

/// Remote chat completion payload sent over mTLS 1.3 (`POST /mesh/v1/chat/completions`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteChatRequest {
    pub messages: Vec<ChatMessageInput>,
    pub model_id: Option<String>,
    pub temperature: Option<f32>,
    #[serde(default = "default_true")]
    pub stream: bool,
    #[serde(default)]
    pub thinking_level: Option<ThinkingLevel>,
    /// Optional structured multi-turn conversation (`AgentChatMessage`) for native tool-calling.
    /// When non-empty (or when `tools` is non-empty), takes precedence over `messages`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_messages: Vec<AgentChatMessage>,
    /// Optional OpenAI-format `tools` JSON schemas passed to `llama-server`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<serde_json::Value>,
    /// Optional chat goal ID so `POST /mesh/v1/chat/abort` can cancel this specific stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<Uuid>,
    /// Optional `cache_prompt` override for the peer's inference backend (e.g. `Some(false)` for
    /// one-shot title summaries so they don't evict an active conversation's KV cache).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_prompt: Option<bool>,
}

fn default_true() -> bool {
    true
}

/// Non-streaming or final completion summary returned by a remote peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteChatDonePayload {
    pub content: String,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    pub responder_node_id: String,
    pub responder_display_name: String,
    /// Structured tool calls emitted by the remote worker when invoked in tool-aware multi-turn mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_ms: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
}

/// SSE event stream emitted by `POST /mesh/v1/chat/completions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteChatSseEvent {
    Delta { delta: String },
    Done { payload: RemoteChatDonePayload },
    Yielded { event: YieldEvent },
    Error { error: String },
}

/// Preemptible subtask payload sent by the Conductor to an idle worker (`POST /mesh/v1/subtasks/execute`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteSubtaskRequest {
    pub task_id: Uuid,
    pub lease_id: Uuid,
    pub prompt: String,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Optional structured multi-turn conversation history (`AgentChatMessage`) for native tool-calling
    /// and KV-cache prefix reuse across ReAct turns. When non-empty, takes precedence over `prompt`/`system_prompt`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<AgentChatMessage>,
    /// Optional OpenAI-format `tools` JSON schemas passed directly to `llama-server --jinja`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<serde_json::Value>,
    #[serde(default)]
    pub thinking_level: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thought_budget_tokens: Option<u32>,
}

/// SSE event stream emitted by `POST /mesh/v1/subtasks/execute`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteSubtaskSseEvent {
    Delta { delta: String },
    Completed { payload: RemoteChatDonePayload },
    Yielded { event: YieldEvent },
    Error { error: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct YieldAckResponse {
    pub recorded: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RemoteAbortRequest {
    #[serde(default)]
    pub goal_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteAbortResponse {
    pub aborted: bool,
}

/// Remote workspace agent chat request (`POST /mesh/v1/chat/agent`) forwarded over mTLS 1.3
/// to the peer that owns a registered project workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteAgentChatRequest {
    pub goal_id: Uuid,
    pub workspace_id: Uuid,
    pub content: String,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub target_node_id: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub thinking_level: Option<ThinkingLevel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChatAttachmentInput>,
    #[serde(default)]
    pub trust_profile_override: Option<TrustProfile>,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
}

/// Request payload sent to `POST /mesh/v1/approvals/:approval_id/resolve` to unblock a paused
/// agent tool approval on the peer running the turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvePermissionApprovalMeshRequest {
    pub status: PermissionApprovalStatus,
}

/// Live streaming SSE event emitted by `POST /mesh/v1/chat/agent` and the unified chat pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteAgentChatSseEvent {
    Delta {
        delta: String,
    },
    SessionContextLoaded {
        snapshot: symphony_orchestrator::SessionContextSnapshot,
    },
    SkillLoaded {
        skill_name: String,
        scope: String,
    },
    ToolStart {
        turn: usize,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    ToolEnd {
        turn: usize,
        call_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    ToolBackgrounded {
        turn: usize,
        call_id: String,
        job_id: String,
        tool_name: String,
    },
    BackgroundJobCompleted {
        job_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    SubagentProgress {
        update: symphony_orchestrator::SubagentProgressUpdate,
    },
    Done {
        response: Box<symphony_inference::ChatTurnResponse>,
        #[serde(default)]
        bundle: Option<Box<GoalDetailBundle>>,
    },
    Error {
        error: String,
    },
}

/// Mesh-wide live chat event synchronized across all paired devices so Orchestrate stays
/// identically in sync in real time regardless of which device initiated the turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeshLiveChatEvent {
    TurnStarted {
        goal_id: Uuid,
        origin_node_id: String,
    },
    TitleUpdated {
        goal_id: Uuid,
        title: String,
    },
    Delta {
        goal_id: Uuid,
        delta: String,
    },
    SessionContextLoaded {
        goal_id: Uuid,
        snapshot: symphony_orchestrator::SessionContextSnapshot,
    },
    SkillLoaded {
        goal_id: Uuid,
        skill_name: String,
        scope: String,
    },
    ToolStart {
        goal_id: Uuid,
        turn: usize,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    ToolEnd {
        goal_id: Uuid,
        turn: usize,
        call_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    ToolBackgrounded {
        goal_id: Uuid,
        turn: usize,
        call_id: String,
        job_id: String,
        tool_name: String,
    },
    BackgroundJobCompleted {
        goal_id: Uuid,
        job_id: String,
        tool_name: String,
        success: bool,
        duration_ms: u64,
        output_preview: String,
        #[serde(default)]
        modified_files: Vec<String>,
    },
    SubagentProgress {
        goal_id: Uuid,
        update: symphony_orchestrator::SubagentProgressUpdate,
    },
    BundleSynced {
        goal_id: Uuid,
    },
    ReadStateUpdated {
        goal_id: Uuid,
        last_read_at: chrono::DateTime<Utc>,
    },
    TurnFinished {
        goal_id: Uuid,
        #[serde(default)]
        error: Option<String>,
    },
}

impl MeshLiveChatEvent {
    pub fn goal_id(&self) -> Uuid {
        match self {
            Self::TurnStarted { goal_id, .. }
            | Self::TitleUpdated { goal_id, .. }
            | Self::Delta { goal_id, .. }
            | Self::SessionContextLoaded { goal_id, .. }
            | Self::SkillLoaded { goal_id, .. }
            | Self::ToolStart { goal_id, .. }
            | Self::ToolEnd { goal_id, .. }
            | Self::ToolBackgrounded { goal_id, .. }
            | Self::BackgroundJobCompleted { goal_id, .. }
            | Self::SubagentProgress { goal_id, .. }
            | Self::BundleSynced { goal_id }
            | Self::ReadStateUpdated { goal_id, .. }
            | Self::TurnFinished { goal_id, .. } => *goal_id,
        }
    }
}

/// Snapshot of an in-flight chat turn so any device opening Orchestrate mid-turn immediately
/// catches up to the exact live streamed text and running tool state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveChatStreamSnapshot {
    pub goal_id: Uuid,
    pub origin_node_id: String,
    pub started_at: chrono::DateTime<Utc>,
    #[serde(default)]
    pub events: Vec<MeshLiveChatEvent>,
}

/// Batched live chat events pushed over mTLS 1.3 (`POST /mesh/v1/chat/live-events`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteLiveChatEventsBatch {
    pub events: Vec<MeshLiveChatEvent>,
    #[serde(default)]
    pub bundles: Vec<GoalDetailBundle>,
}

/// Cross-device OS notification withdrawal payload (`POST /mesh/v1/notifications/dismiss`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationDismissPayload {
    #[serde(default)]
    pub keys: Vec<String>,
}

type MeshApiResult<T> = std::result::Result<Json<T>, (StatusCode, Json<serde_json::Value>)>;

fn mesh_err(
    status: StatusCode,
    msg: impl std::fmt::Display,
) -> (StatusCode, Json<serde_json::Value>) {
    (
        status,
        Json(serde_json::json!({ "error": msg.to_string() })),
    )
}

/// Middleware enforcing mutual TLS client certificate verification on all `/mesh/v1/*` RPC routes
/// (except `/mesh/v1/pair/join`). Unpaired devices on the same Wi-Fi receive `401 Unauthorized`.
async fn require_mtls_peer(req: Request<Body>, next: Next) -> Response {
    if req.extensions().get::<AuthenticatedPeer>().is_none() {
        return mesh_err(
            StatusCode::UNAUTHORIZED,
            "mutual TLS 1.3 client certificate required for Symphony mesh RPCs",
        )
        .into_response();
    }
    next.run(req).await
}

/// Middleware enforcing that the authenticated mTLS peer is locally granted
/// `PeerSyncScope::ComputeAndWorkspaces` before allowing workspace, chat, automation, memory,
/// permission, exec, or delegated pairing RPCs. Compute-only peers receive `403 Forbidden`.
async fn require_workspace_sync_peer(
    State(inner): State<Arc<MeshInner>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let Some(peer) = req.extensions().get::<AuthenticatedPeer>() else {
        return mesh_err(
            StatusCode::UNAUTHORIZED,
            "mutual TLS 1.3 client certificate required for Symphony mesh RPCs",
        )
        .into_response();
    };
    if !inner.peer_allows_workspace_sync(&peer.node_id) {
        return mesh_err(
            StatusCode::FORBIDDEN,
            "peer is restricted to compute-only sharing on this device",
        )
        .into_response();
    }
    next.run(req).await
}

/// Builds the Axum router mounted on the TLS 1.3 mesh listener.
pub fn build_mesh_router(inner: Arc<MeshInner>) -> Router {
    let workspace_sync_routes = Router::new()
        .route(
            "/mesh/v1/pair/delegate-ticket",
            post(handle_delegate_ticket),
        )
        .route("/mesh/v1/chat/agent", post(handle_remote_agent_chat))
        .route(
            "/mesh/v1/chat/live-events",
            post(handle_remote_live_chat_events),
        )
        .route("/mesh/v1/chat/live", get(handle_mesh_get_live_streams))
        .route(
            "/mesh/v1/attachments/:sha256",
            get(handle_get_attachment_blob),
        )
        .route("/mesh/v1/exec/rpc", post(handle_remote_exec_rpc))
        .route(
            "/mesh/v1/goals/sync-bundle",
            post(handle_mesh_sync_goal_bundle),
        )
        .route(
            "/mesh/v1/goals/read-state",
            post(handle_mesh_sync_goal_read_state),
        )
        .route(
            "/mesh/v1/notifications/dismiss",
            post(handle_mesh_dismiss_notifications),
        )
        .route(
            "/mesh/v1/goals/:goal_id",
            get(handle_mesh_get_goal_bundle).delete(handle_mesh_delete_goal),
        )
        .route(
            "/mesh/v1/approvals/:approval_id/resolve",
            post(handle_mesh_resolve_permission_approval),
        )
        .route(
            "/mesh/v1/orchestrator/delegations",
            get(handle_mesh_list_delegations),
        )
        .route(
            "/mesh/v1/automations/sync-bundle",
            post(handle_mesh_sync_automation_bundle),
        )
        .route(
            "/mesh/v1/automations/active-runs",
            post(handle_mesh_remote_active_automation_runs),
        )
        .route(
            "/mesh/v1/automations/:automation_id",
            get(handle_mesh_get_automation_bundle).delete(handle_mesh_delete_automation),
        )
        .route(
            "/mesh/v1/automations/:automation_id/run",
            post(handle_mesh_run_automation),
        )
        .route(
            "/mesh/v1/automations/:automation_id/cancel",
            post(handle_mesh_cancel_automation),
        )
        .route(
            "/mesh/v1/workspaces/:workspace_id/memories",
            get(handle_mesh_get_workspace_memories),
        )
        .route(
            "/mesh/v1/workspaces/:workspace_id/memories/sync",
            post(handle_mesh_sync_workspace_memories),
        )
        .route("/mesh/v1/permissions", get(handle_mesh_get_permissions))
        .route(
            "/mesh/v1/permissions/sync",
            post(handle_mesh_sync_permissions),
        )
        .route(
            "/mesh/v1/checkpoints/:checkpoint_id/diff",
            get(handle_mesh_get_checkpoint_diff),
        )
        .route(
            "/mesh/v1/checkpoints/undo",
            post(handle_mesh_undo_checkpoint),
        )
        .layer(middleware::from_fn_with_state(
            inner.clone(),
            require_workspace_sync_peer,
        ));

    let authed_routes = Router::new()
        .route("/mesh/v1/manifest", get(handle_get_manifest))
        .route("/mesh/v1/announce", post(handle_post_announce))
        .route("/mesh/v1/ws", get(handle_ws_upgrade))
        .route("/mesh/v1/chat/completions", post(handle_remote_chat))
        .route("/mesh/v1/chat/abort", post(handle_remote_abort))
        .route("/mesh/v1/subtasks/execute", post(handle_remote_subtask))
        .route("/mesh/v1/yield", post(handle_remote_yield))
        .route("/mesh/v1/models/blobs", get(handle_list_model_blobs))
        .route("/mesh/v1/models/blobs/:sha256", get(handle_get_model_blob))
        .merge(workspace_sync_routes)
        .layer(middleware::from_fn(require_mtls_peer));

    Router::new()
        .route("/mesh/v1/pair/join", post(handle_pair_join))
        .merge(authed_routes)
        .with_state(inner)
}

/// Spawns the TLS 1.3 HTTP/2 + HTTP/1.1 + WebSocket server on `bind_addr`, returning the bound `SocketAddr`.
pub async fn spawn_mtls_mesh_server(
    bind_addr: SocketAddr,
    server_tls_config: Arc<RwLock<Arc<ServerConfig>>>,
    inner: Arc<MeshInner>,
    shutdown: CancellationToken,
) -> Result<SocketAddr> {
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let router = build_mesh_router(inner.clone());

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    break;
                }
                accept_res = listener.accept() => {
                    let (tcp_stream, remote_addr) = match accept_res {
                        Ok(pair) => pair,
                        Err(err) => {
                            warn!(error = %err, "mesh TCP accept error");
                            continue;
                        }
                    };
                    let _ = tcp_stream.set_nodelay(true);

                    let tls_cfg = match server_tls_config.read() {
                        Ok(g) => g.clone(),
                        Err(_) => continue,
                    };
                    let acceptor = TlsAcceptor::from(tls_cfg);
                    let router_conn = router.clone();
                    let store_conn = inner.runtime.store().clone();

                    tokio::spawn(async move {
                        let tls_stream = match tokio::time::timeout(
                            Duration::from_secs(6),
                            acceptor.accept(tcp_stream),
                        )
                        .await
                        {
                            Ok(Ok(s)) => s,
                            Ok(Err(err)) => {
                                debug!(peer = %remote_addr, error = %err, "rejected TLS 1.3 handshake");
                                return;
                            }
                            Err(_) => {
                                debug!(peer = %remote_addr, "TLS 1.3 handshake timed out");
                                return;
                            }
                        };

                        let mut authed_peer: Option<AuthenticatedPeer> = None;
                        if let Some(certs) = tls_stream.get_ref().1.peer_certificates() {
                            if let Some(leaf) = certs.first() {
                                match extract_node_id_from_cert_der(leaf.as_ref()) {
                                    Ok((node_id, cert_sha256)) => {
                                        if store_conn.is_cert_revoked(&cert_sha256).unwrap_or(false) {
                                            warn!(
                                                peer_id = %node_id,
                                                cert_sha256 = %cert_sha256,
                                                "rejecting revoked peer certificate"
                                            );
                                            return;
                                        }
                                        authed_peer = Some(AuthenticatedPeer {
                                            node_id,
                                            cert_sha256,
                                            remote_addr,
                                        });
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "client certificate missing valid NodeId");
                                        return;
                                    }
                                }
                            }
                        }

                        let svc = service_fn(move |mut req: Request<Incoming>| {
                            let router_svc = router_conn.clone();
                            let peer_ext = authed_peer.clone();
                            async move {
                                req.extensions_mut().insert(PeerSocketAddr(remote_addr));
                                if let Some(p) = peer_ext {
                                    req.extensions_mut().insert(p);
                                }
                                router_svc.oneshot(req).await
                            }
                        });

                        let io = TokioIo::new(tls_stream);
                        if let Err(err) = HyperAutoBuilder::new(TokioExecutor::new())
                            .serve_connection_with_upgrades(io, svc)
                            .await
                        {
                            debug!(peer = %remote_addr, error = %err, "mesh connection closed");
                        }
                    });
                }
            }
        }
    });

    Ok(local_addr)
}

async fn handle_pair_join(
    State(inner): State<Arc<MeshInner>>,
    Extension(PeerSocketAddr(remote_addr)): Extension<PeerSocketAddr>,
    Json(req): Json<PairJoinRequest>,
) -> MeshApiResult<PairJoinResponse> {
    verify_signed_manifest(&req.joiner_manifest)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    if req.joiner_manifest.manifest.node_id != req.joiner_node_id {
        return Err(mesh_err(
            StatusCode::BAD_REQUEST,
            "joiner manifest node_id does not match request joiner_node_id",
        ));
    }

    let host_sync_scope = inner
        .pairing_book
        .verify_and_consume(&req.joiner_node_id, &req.auth, Utc::now())
        .map_err(|e| mesh_err(StatusCode::FORBIDDEN, e))?;

    let issued_identity = inner
        .issue_certificate_for_peer(&req.joiner_node_id, &[remote_addr.ip()])
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;

    let joiner_endpoint = SocketAddr::new(remote_addr.ip(), req.joiner_mesh_port);
    let accepted_workspaces = if host_sync_scope.allows_workspaces() {
        req.joiner_workspaces
    } else {
        Vec::new()
    };
    inner
        .record_authenticated_peer(
            &req.joiner_node_id,
            &issued_identity.cert_sha256,
            joiner_endpoint,
            req.joiner_manifest,
            req.joiner_platform,
            false,
            Vec::new(),
            None,
            accepted_workspaces,
            !host_sync_scope.allows_workspaces(),
            None,
            Some(host_sync_scope),
            Some(req.joiner_sync_scope),
        )
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let local_bundle = inner
        .build_local_announcement_for_scope(host_sync_scope)
        .await
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(PairJoinResponse {
        issued_identity,
        issuer_manifest: local_bundle.signed_manifest,
        issuer_platform: local_bundle.platform,
        issuer_mesh_port: local_bundle.mesh_port,
        issuer_workspaces: local_bundle.workspaces,
        issuer_sync_scope: host_sync_scope,
    }))
}

async fn handle_get_manifest(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
) -> MeshApiResult<NodeAnnouncementBundle> {
    let scope = inner.peer_sync_scope(&peer.node_id);
    let bundle = inner
        .build_local_announcement_for_scope(scope)
        .await
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(bundle))
}

async fn handle_post_announce(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Json(incoming): Json<NodeAnnouncementBundle>,
) -> MeshApiResult<NodeAnnouncementBundle> {
    verify_signed_manifest(&incoming.signed_manifest)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    if incoming.signed_manifest.manifest.node_id != peer.node_id {
        return Err(mesh_err(
            StatusCode::FORBIDDEN,
            "manifest node_id does not match authenticated mTLS client certificate",
        ));
    }

    let local_scope = inner.peer_sync_scope(&peer.node_id);
    let remote_scope = incoming.granted_sync_scope;
    let allow_workspace_sync = local_scope.allows_workspaces() && remote_scope.allows_workspaces();

    let endpoint = SocketAddr::new(peer.remote_addr.ip(), incoming.mesh_port);
    let incoming_digests = incoming.chat_digests;
    let incoming_deleted = incoming.deleted_goal_ids;
    let incoming_live_streams = incoming.active_chat_streams;
    let incoming_auto_digests = incoming.automation_digests;
    let incoming_deleted_autos = incoming.deleted_automation_ids;
    let incoming_active_autos = incoming.active_automation_runs;
    let incoming_custom_catalog = incoming.custom_catalog_entries;
    let incoming_memory_digests = incoming.workspace_memory_digests;
    let incoming_permission_digests = incoming.permission_digests;
    if allow_workspace_sync && !incoming_custom_catalog.is_empty() {
        let _ = inner
            .runtime
            .store()
            .merge_remote_custom_catalog_entries(&incoming_custom_catalog);
    }
    let accepted_workspaces = if allow_workspace_sync {
        incoming.workspaces
    } else {
        Vec::new()
    };
    inner
        .record_authenticated_peer(
            &peer.node_id,
            &peer.cert_sha256,
            endpoint,
            incoming.signed_manifest,
            incoming.platform,
            incoming.is_ca_issuer,
            incoming.cached_models,
            Some(incoming.shared_external_providers),
            accepted_workspaces,
            true,
            None,
            None,
            Some(remote_scope),
        )
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    inner.mark_peer_inbound_seen(&peer.node_id);
    inner.reconcile_peer_live_streams(
        &peer.node_id,
        if allow_workspace_sync {
            incoming_live_streams
        } else {
            Vec::new()
        },
    );
    inner.reconcile_peer_active_automation_runs(
        &peer.node_id,
        if allow_workspace_sync {
            incoming_active_autos
        } else {
            Vec::new()
        },
    );

    if allow_workspace_sync {
        let has_local_chats = !inner.build_local_chat_digests().is_empty()
            || !inner
                .runtime
                .store()
                .list_deleted_goal_ids()
                .unwrap_or_default()
                .is_empty();
        let should_sync_chats =
            !incoming_digests.is_empty() || !incoming_deleted.is_empty() || has_local_chats;

        let has_local_autos = !inner.build_local_automation_digests().is_empty()
            || !inner
                .runtime
                .store()
                .list_deleted_automation_ids()
                .unwrap_or_default()
                .is_empty();
        let should_sync_autos = !incoming_auto_digests.is_empty()
            || !incoming_deleted_autos.is_empty()
            || has_local_autos;

        // Reconcile chats BEFORE automations sequentially so automation runs and checkpoints
        // always find their referenced `goal_id` rows already synced.
        if should_sync_chats || should_sync_autos {
            let sync_inner = inner.clone();
            let sync_peer_id = peer.node_id.clone();
            tokio::spawn(async move {
                if should_sync_chats {
                    sync_inner
                        .reconcile_peer_chats(
                            sync_peer_id.clone(),
                            endpoint,
                            incoming_digests,
                            incoming_deleted,
                        )
                        .await;
                }
                if should_sync_autos {
                    sync_inner
                        .reconcile_peer_automations(
                            sync_peer_id,
                            endpoint,
                            incoming_auto_digests,
                            incoming_deleted_autos,
                        )
                        .await;
                }
            });
        }

        let has_local_memories = !inner.build_local_workspace_memory_digests().is_empty();
        if !incoming_memory_digests.is_empty() || has_local_memories {
            let sync_inner = inner.clone();
            let sync_peer_id = peer.node_id.clone();
            tokio::spawn(async move {
                sync_inner
                    .reconcile_peer_workspace_memories(
                        sync_peer_id,
                        endpoint,
                        incoming_memory_digests,
                    )
                    .await;
            });
        }

        let has_local_permissions = !inner.build_local_permission_digests().is_empty();
        if !incoming_permission_digests.is_empty() || has_local_permissions {
            let sync_inner = inner.clone();
            let sync_peer_id = peer.node_id.clone();
            tokio::spawn(async move {
                sync_inner
                    .reconcile_peer_permissions(sync_peer_id, endpoint, incoming_permission_digests)
                    .await;
            });
        }
    }

    let reply = inner
        .build_local_announcement_for_scope(local_scope)
        .await
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(reply))
}

async fn handle_delegate_ticket(
    State(inner): State<Arc<MeshInner>>,
    body: Option<Json<DelegateTicketRequest>>,
) -> MeshApiResult<PairingTicketWithQr> {
    let sync_scope = body.map(|Json(req)| req.sync_scope).unwrap_or_default();
    let ticket = inner
        .create_local_ca_pairing_ticket(sync_scope)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(ticket))
}

async fn handle_ws_upgrade(
    ws: WebSocketUpgrade,
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| serve_mesh_websocket(socket, inner, peer))
}

async fn serve_mesh_websocket(
    mut socket: WebSocket,
    inner: Arc<MeshInner>,
    peer: AuthenticatedPeer,
) {
    if let Ok(bundle) = inner.build_local_announcement().await {
        let msg = MeshRpcMessage::AnnounceCapabilities(bundle.signed_manifest);
        if let Ok(text) = serde_json::to_string(&msg) {
            let _ = socket.send(WsMessage::Text(text)).await;
        }
    }

    while let Some(Ok(frame)) = socket.next().await {
        match frame {
            WsMessage::Text(txt) => {
                let Ok(rpc) = serde_json::from_str::<MeshRpcMessage>(&txt) else {
                    continue;
                };
                match rpc {
                    MeshRpcMessage::AnnounceCapabilities(signed) => {
                        if verify_signed_manifest(&signed).is_ok()
                            && signed.manifest.node_id == peer.node_id
                        {
                            let _ = inner.update_peer_manifest_only(
                                &peer.node_id,
                                &peer.cert_sha256,
                                signed,
                            );
                        }
                    }
                    MeshRpcMessage::Ping { sent_at } => {
                        let pong = MeshRpcMessage::Pong {
                            sent_at,
                            replied_at: Utc::now(),
                        };
                        if let Ok(resp) = serde_json::to_string(&pong) {
                            let _ = socket.send(WsMessage::Text(resp)).await;
                        }
                    }
                    MeshRpcMessage::QueryModelBlob { sha256 } => {
                        let blob = inner.lookup_shareable_local_blob(&sha256);
                        let reply = MeshRpcMessage::ModelBlobAvailability {
                            sha256,
                            available: blob.is_some(),
                            size_bytes: blob.map(|m| m.size_bytes),
                        };
                        if let Ok(resp) = serde_json::to_string(&reply) {
                            let _ = socket.send(WsMessage::Text(resp)).await;
                        }
                    }
                    MeshRpcMessage::WorkerYield(ev) => {
                        if ev.worker_node_id == peer.node_id {
                            inner.record_yield_event(ev);
                        }
                    }
                    MeshRpcMessage::GoalBundleUpdated { bundle }
                        if inner.peer_allows_workspace_sync(&peer.node_id) =>
                    {
                        let _ = inner.runtime.store().sync_goal_bundle(&bundle);
                    }
                    _ => {}
                }
            }
            WsMessage::Close(_) => break,
            _ => {}
        }
    }
}

fn validate_remote_external_proxy_access(
    inner: &MeshInner,
    provider_id: &str,
    upstream_model: &str,
) -> std::result::Result<symphony_core::domain::ExternalProviderConfig, Response> {
    let policy = inner
        .runtime
        .get_external_provider_policy()
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e).into_response())?;
    if !policy.share_with_lan {
        return Err(mesh_err(
            StatusCode::FORBIDDEN,
            "External provider LAN proxying is disabled on this peer",
        )
        .into_response());
    }
    let Some(provider) = inner
        .runtime
        .get_external_provider(provider_id)
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e).into_response())?
    else {
        return Err(mesh_err(
            StatusCode::NOT_FOUND,
            format!("External provider '{provider_id}' is not configured on this peer"),
        )
        .into_response());
    };
    if !provider.enabled {
        return Err(mesh_err(
            StatusCode::FORBIDDEN,
            format!(
                "External provider '{}' is disabled on this peer",
                provider.name
            ),
        )
        .into_response());
    }
    let model_exposed = provider
        .models
        .iter()
        .any(|m| m.id == upstream_model && m.enabled && m.available);
    if !model_exposed {
        return Err(mesh_err(
            StatusCode::FORBIDDEN,
            format!(
                "Model '{upstream_model}' is not exposed for LAN proxying on provider '{}'",
                provider.name
            ),
        )
        .into_response());
    }
    Ok(provider)
}

async fn handle_remote_chat(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Json(req): Json<RemoteChatRequest>,
) -> Response {
    let Ok(cfg) = inner.runtime.node_config() else {
        return mesh_err(StatusCode::INTERNAL_SERVER_ERROR, "node config error").into_response();
    };

    // Proxied external API requests (`provider:<provider_id>:<upstream_model>`) are governed by
    // `ExternalProviderPolicy::share_with_lan` independently of local GPU `share_enabled`.
    if let Some((provider_id, upstream_model)) = req
        .model_id
        .as_deref()
        .map(str::trim)
        .and_then(parse_external_model_id)
    {
        let provider_id = provider_id.to_string();
        let upstream_model = upstream_model.to_string();
        let provider =
            match validate_remote_external_proxy_access(&inner, &provider_id, &upstream_model) {
                Ok(p) => p,
                Err(resp) => return resp,
            };

        let agent_messages = if !req.agent_messages.is_empty() {
            req.agent_messages
        } else {
            req.messages
                .into_iter()
                .map(|m| {
                    let mut msg = AgentChatMessage::user_with_content(m.content);
                    msg.role = m.role;
                    msg
                })
                .collect()
        };
        let responder_node_id = cfg.node_id.to_string();
        let responder_display_name = format!("{} ({})", provider.name, cfg.display_name);

        if !req.stream {
            return match inner
                .runtime
                .stream_external_provider_chat(
                    &provider_id,
                    &upstream_model,
                    &agent_messages,
                    &req.tools,
                    &ChatCompletionOptions::new()
                        .with_temperature(req.temperature)
                        .with_thinking(req.thinking_level),
                    |_| {},
                )
                .await
            {
                Ok(out) => Json(RemoteChatDonePayload {
                    content: out.content,
                    tokens_generated: out.tokens_generated,
                    tok_per_sec: out.tok_per_sec,
                    model_id: out.model_id,
                    responder_node_id,
                    responder_display_name,
                    tool_calls: out.tool_calls,
                    prompt_tokens: out.prompt_tokens,
                    prefill_ms: out.prefill_ms,
                    truncated: out.truncated,
                })
                .into_response(),
                Err(e) => mesh_err(StatusCode::BAD_REQUEST, e).into_response(),
            };
        }

        struct ProxyGoalOwnerGuard {
            inner: Arc<MeshInner>,
            goal_id: Uuid,
            owner: NodeId,
        }
        impl Drop for ProxyGoalOwnerGuard {
            fn drop(&mut self) {
                if let Ok(mut g) = self.inner.remote_compute_goal_owners.lock() {
                    if g.get(&self.goal_id) == Some(&self.owner) {
                        g.remove(&self.goal_id);
                    }
                }
            }
        }

        let (tx, rx) = mpsc::unbounded_channel::<RemoteChatSseEvent>();
        let (client_cancel, goal_cancel_guard, goal_owner_guard) = match req.goal_id {
            Some(gid) => {
                let (tok, guard) = inner.runtime.begin_goal_turn(gid);
                if let Ok(mut g) = inner.remote_compute_goal_owners.lock() {
                    g.insert(gid, peer.node_id.clone());
                }
                let owner_guard = ProxyGoalOwnerGuard {
                    inner: Arc::clone(&inner),
                    goal_id: gid,
                    owner: peer.node_id.clone(),
                };
                (tok, Some(guard), Some(owner_guard))
            }
            None => (CancellationToken::new(), None, None),
        };
        let worker_client_cancel = client_cancel.clone();
        let runtime = inner.runtime.clone();
        let tools = req.tools;
        let temperature = req.temperature;
        let thinking_level = req.thinking_level;

        tokio::spawn(async move {
            let _goal_cancel_guard = goal_cancel_guard;
            let _goal_owner_guard = goal_owner_guard;
            let tx_delta = tx.clone();
            let res = runtime
                .stream_external_provider_chat(
                    &provider_id,
                    &upstream_model,
                    &agent_messages,
                    &tools,
                    &ChatCompletionOptions::new()
                        .with_temperature(temperature)
                        .with_thinking(thinking_level)
                        .with_cancel(Some(worker_client_cancel)),
                    move |delta| {
                        let _ = tx_delta.send(RemoteChatSseEvent::Delta {
                            delta: delta.to_string(),
                        });
                    },
                )
                .await;

            match res {
                Ok(out) => {
                    let _ = tx.send(RemoteChatSseEvent::Done {
                        payload: RemoteChatDonePayload {
                            content: out.content,
                            tokens_generated: out.tokens_generated,
                            tok_per_sec: out.tok_per_sec,
                            model_id: out.model_id,
                            responder_node_id,
                            responder_display_name,
                            tool_calls: out.tool_calls,
                            prompt_tokens: out.prompt_tokens,
                            prefill_ms: out.prefill_ms,
                            truncated: out.truncated,
                        },
                    });
                }
                Err(err) => {
                    let _ = tx.send(RemoteChatSseEvent::Error {
                        error: err.to_string(),
                    });
                }
            }
        });

        struct ProxySseDisconnectGuard {
            cancel: CancellationToken,
        }
        impl Drop for ProxySseDisconnectGuard {
            fn drop(&mut self) {
                self.cancel.cancel();
            }
        }
        let guard = ProxySseDisconnectGuard {
            cancel: client_cancel,
        };
        let stream =
            futures_util::stream::unfold((rx, guard), |(mut receiver, guard)| async move {
                let evt = receiver.recv().await?;
                let json = serde_json::to_string(&evt).unwrap_or_default();
                Some((
                    Ok::<Event, Infallible>(Event::default().data(json)),
                    (receiver, guard),
                ))
            });
        return Sse::new(stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
            .into_response();
    }

    if !cfg.idle_policy.share_enabled {
        return mesh_err(
            StatusCode::FORBIDDEN,
            "Share Idle Compute is currently paused on this peer",
        )
        .into_response();
    }

    let use_structured_tools = !req.agent_messages.is_empty() || !req.tools.is_empty();

    if !req.stream {
        if use_structured_tools {
            let agent_messages = if !req.agent_messages.is_empty() {
                req.agent_messages
            } else {
                req.messages
                    .into_iter()
                    .map(|m| {
                        let mut msg = AgentChatMessage::user_with_content(m.content);
                        msg.role = m.role;
                        msg
                    })
                    .collect()
            };
            let tools_opt = (!req.tools.is_empty()).then_some(req.tools);
            return match inner
                .runtime
                .stream_peer_chat_with_tools_preemptible(
                    &agent_messages,
                    tools_opt.as_deref(),
                    ChatCompletionOptions::new()
                        .with_model_hint(req.model_id)
                        .with_temperature(req.temperature)
                        .with_thinking(req.thinking_level)
                        .with_cache_prompt_opt(req.cache_prompt),
                    |_| {},
                )
                .await
            {
                Ok(PreemptibleToolCompletionOutcome::Completed(out)) => {
                    Json(RemoteChatDonePayload {
                        content: out.content,
                        tokens_generated: out.tokens_generated,
                        tok_per_sec: out.tok_per_sec,
                        model_id: out.model_id,
                        responder_node_id: cfg.node_id.to_string(),
                        responder_display_name: cfg.display_name,
                        tool_calls: out.tool_calls,
                        prompt_tokens: out.prompt_tokens,
                        prefill_ms: out.prefill_ms,
                        truncated: out.truncated,
                    })
                    .into_response()
                }
                Ok(PreemptibleToolCompletionOutcome::Yielded(ev)) => mesh_err(
                    StatusCode::CONFLICT,
                    format!("worker preempted ({:?})", ev.reason),
                )
                .into_response(),
                Err(e) => mesh_err(StatusCode::BAD_REQUEST, e).into_response(),
            };
        }

        return match inner
            .runtime
            .stream_peer_chat_preemptible(
                &req.messages,
                ChatCompletionOptions::new()
                    .with_model_hint(req.model_id)
                    .with_temperature(req.temperature)
                    .with_thinking(req.thinking_level)
                    .with_cache_prompt_opt(req.cache_prompt),
                |_| {},
            )
            .await
        {
            Ok(PreemptibleCompletionOutcome::Completed(out)) => Json(RemoteChatDonePayload {
                content: out.content,
                tokens_generated: out.tokens_generated,
                tok_per_sec: out.tok_per_sec,
                model_id: out.model_id,
                responder_node_id: cfg.node_id.to_string(),
                responder_display_name: cfg.display_name,
                tool_calls: Vec::new(),
                prompt_tokens: out.prompt_tokens,
                prefill_ms: out.prefill_ms,
                truncated: out.truncated,
            })
            .into_response(),
            Ok(PreemptibleCompletionOutcome::Yielded(ev)) => mesh_err(
                StatusCode::CONFLICT,
                format!("worker preempted ({:?})", ev.reason),
            )
            .into_response(),
            Err(e) => mesh_err(StatusCode::BAD_REQUEST, e).into_response(),
        };
    }

    struct RemoteComputeGoalOwnerGuard {
        inner: Arc<MeshInner>,
        goal_id: Uuid,
        owner: NodeId,
    }
    impl Drop for RemoteComputeGoalOwnerGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = self.inner.remote_compute_goal_owners.lock() {
                if g.get(&self.goal_id) == Some(&self.owner) {
                    g.remove(&self.goal_id);
                }
            }
        }
    }

    let (tx, rx) = mpsc::unbounded_channel::<RemoteChatSseEvent>();
    let (client_cancel, goal_cancel_guard, goal_owner_guard) = match req.goal_id {
        Some(gid) => {
            let (tok, guard) = inner.runtime.begin_goal_turn(gid);
            if let Ok(mut g) = inner.remote_compute_goal_owners.lock() {
                g.insert(gid, peer.node_id.clone());
            }
            let owner_guard = RemoteComputeGoalOwnerGuard {
                inner: Arc::clone(&inner),
                goal_id: gid,
                owner: peer.node_id.clone(),
            };
            (tok, Some(guard), Some(owner_guard))
        }
        None => (CancellationToken::new(), None, None),
    };
    let worker_client_cancel = client_cancel.clone();
    let runtime = inner.runtime.clone();
    let responder_node_id = cfg.node_id.to_string();
    let responder_display_name = cfg.display_name;

    if use_structured_tools {
        let agent_messages = if !req.agent_messages.is_empty() {
            req.agent_messages
        } else {
            req.messages
                .into_iter()
                .map(|m| {
                    let mut msg = AgentChatMessage::user_with_content(m.content);
                    msg.role = m.role;
                    msg
                })
                .collect()
        };
        let tools_opt = (!req.tools.is_empty()).then_some(req.tools);

        tokio::spawn(async move {
            let _goal_cancel_guard = goal_cancel_guard;
            let _goal_owner_guard = goal_owner_guard;
            let tx_delta = tx.clone();
            let res = runtime
                .stream_peer_chat_with_tools_preemptible(
                    &agent_messages,
                    tools_opt.as_deref(),
                    ChatCompletionOptions::new()
                        .with_model_hint(req.model_id)
                        .with_temperature(req.temperature)
                        .with_thinking(req.thinking_level)
                        .with_cache_prompt_opt(req.cache_prompt)
                        .with_cancel(Some(worker_client_cancel)),
                    move |delta| {
                        let _ = tx_delta.send(RemoteChatSseEvent::Delta {
                            delta: delta.to_string(),
                        });
                    },
                )
                .await;

            match res {
                Ok(PreemptibleToolCompletionOutcome::Completed(out)) => {
                    let _ = tx.send(RemoteChatSseEvent::Done {
                        payload: RemoteChatDonePayload {
                            content: out.content,
                            tokens_generated: out.tokens_generated,
                            tok_per_sec: out.tok_per_sec,
                            model_id: out.model_id,
                            responder_node_id,
                            responder_display_name,
                            tool_calls: out.tool_calls,
                            prompt_tokens: out.prompt_tokens,
                            prefill_ms: out.prefill_ms,
                            truncated: out.truncated,
                        },
                    });
                }
                Ok(PreemptibleToolCompletionOutcome::Yielded(event)) => {
                    let _ = tx.send(RemoteChatSseEvent::Yielded { event });
                }
                Err(err) => {
                    let _ = tx.send(RemoteChatSseEvent::Error {
                        error: err.to_string(),
                    });
                }
            }
        });
    } else {
        tokio::spawn(async move {
            let _goal_cancel_guard = goal_cancel_guard;
            let _goal_owner_guard = goal_owner_guard;
            let tx_delta = tx.clone();
            let res = runtime
                .stream_peer_chat_preemptible(
                    &req.messages,
                    ChatCompletionOptions::new()
                        .with_model_hint(req.model_id)
                        .with_temperature(req.temperature)
                        .with_thinking(req.thinking_level)
                        .with_cache_prompt_opt(req.cache_prompt)
                        .with_cancel(Some(worker_client_cancel)),
                    move |delta| {
                        let _ = tx_delta.send(RemoteChatSseEvent::Delta {
                            delta: delta.to_string(),
                        });
                    },
                )
                .await;

            match res {
                Ok(PreemptibleCompletionOutcome::Completed(out)) => {
                    let _ = tx.send(RemoteChatSseEvent::Done {
                        payload: RemoteChatDonePayload {
                            content: out.content,
                            tokens_generated: out.tokens_generated,
                            tok_per_sec: out.tok_per_sec,
                            model_id: out.model_id,
                            responder_node_id,
                            responder_display_name,
                            tool_calls: Vec::new(),
                            prompt_tokens: out.prompt_tokens,
                            prefill_ms: out.prefill_ms,
                            truncated: out.truncated,
                        },
                    });
                }
                Ok(PreemptibleCompletionOutcome::Yielded(event)) => {
                    let _ = tx.send(RemoteChatSseEvent::Yielded { event });
                }
                Err(err) => {
                    let _ = tx.send(RemoteChatSseEvent::Error {
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    struct ChatSseDisconnectGuard {
        cancel: CancellationToken,
    }
    impl Drop for ChatSseDisconnectGuard {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    let guard = ChatSseDisconnectGuard {
        cancel: client_cancel,
    };
    let stream = futures_util::stream::unfold((rx, guard), |(mut receiver, guard)| async move {
        let evt = receiver.recv().await?;
        let json = serde_json::to_string(&evt).unwrap_or_default();
        Some((
            Ok::<Event, Infallible>(Event::default().data(json)),
            (receiver, guard),
        ))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response()
}

async fn handle_get_attachment_blob(
    State(inner): State<Arc<MeshInner>>,
    Extension(_peer): Extension<AuthenticatedPeer>,
    Path(sha256): Path<String>,
) -> Response {
    match inner.runtime.paths().read_attachment_blob(&sha256) {
        Ok(Some(bytes)) => {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            (StatusCode::OK, headers, bytes).into_response()
        }
        Ok(None) => mesh_err(StatusCode::NOT_FOUND, "attachment blob not found").into_response(),
        Err(e) => mesh_err(StatusCode::BAD_REQUEST, e).into_response(),
    }
}

async fn handle_remote_agent_chat(
    State(inner): State<Arc<MeshInner>>,
    Extension(_peer): Extension<AuthenticatedPeer>,
    Json(req): Json<RemoteAgentChatRequest>,
) -> Response {
    let Ok(local_cfg) = inner.runtime.node_config() else {
        return mesh_err(StatusCode::INTERNAL_SERVER_ERROR, "node config error").into_response();
    };
    let Some(workspace) = inner
        .runtime
        .store()
        .get_workspace(req.workspace_id)
        .ok()
        .flatten()
    else {
        return mesh_err(
            StatusCode::NOT_FOUND,
            format!("workspace {} not found on this host", req.workspace_id),
        )
        .into_response();
    };

    if let Some(ref owner) = workspace.owner_node_id {
        if *owner != local_cfg.node_id {
            return mesh_err(
                StatusCode::BAD_REQUEST,
                format!(
                    "workspace '{}' is owned by '{}' rather than '{}'",
                    workspace.name, owner, local_cfg.node_id
                ),
            )
            .into_response();
        }
    }

    // Ensure the goal exists on the workspace owner (even if sync raced).
    if inner
        .runtime
        .store()
        .get_goal(req.goal_id)
        .ok()
        .flatten()
        .is_none()
    {
        return mesh_err(
            StatusCode::NOT_FOUND,
            format!("chat session {} not found on workspace host", req.goal_id),
        )
        .into_response();
    }

    // Enforce `share_with_lan` when a remote peer invokes an external provider hosted on this node.
    if let Some((provider_id, upstream_model)) = req
        .model_id
        .as_deref()
        .map(str::trim)
        .and_then(parse_external_model_id)
    {
        if let Err(resp) =
            validate_remote_external_proxy_access(&inner, provider_id, upstream_model)
        {
            return resp;
        }
    }

    let (tx, rx) = mpsc::unbounded_channel::<RemoteAgentChatSseEvent>();
    let mesh = crate::MeshManager {
        inner: inner.clone(),
    };
    let goal_id = req.goal_id;
    let runtime_for_guard = inner.runtime.clone();
    let (cancel_token, cancel_guard) = inner.runtime.begin_goal_turn(goal_id);
    let cancel_for_guard = cancel_token.clone();

    tokio::spawn(async move {
        let _cancel_guard = cancel_guard;
        let mcp = mesh.mcp_manager().clone();
        let res = crate::agent_chat::run_workspace_agent_turn_on_node(
            &mesh,
            &mcp,
            req.goal_id,
            workspace,
            req.content,
            req.attachments,
            req.model_id,
            req.target_node_id,
            req.thinking_level,
            req.read_only,
            Some(tx.clone()),
            None,
            Some(cancel_token),
            req.trust_profile_override,
            req.approval_timeout_secs,
        )
        .await;

        match res {
            Ok(response) => {
                let bundle = mesh
                    .inner
                    .runtime
                    .store()
                    .get_goal_bundle(req.goal_id)
                    .ok()
                    .flatten();
                let _ = tx.send(RemoteAgentChatSseEvent::Done {
                    response: Box::new(response),
                    bundle: bundle.map(Box::new),
                });
            }
            Err(err) => {
                let _ = tx.send(RemoteAgentChatSseEvent::Error {
                    error: err.to_string(),
                });
            }
        }
    });

    struct AgentSseDisconnectGuard {
        runtime: symphony_inference::LocalInferenceRuntime,
        goal_id: Uuid,
        cancel: CancellationToken,
    }
    impl Drop for AgentSseDisconnectGuard {
        fn drop(&mut self) {
            self.cancel.cancel();
            self.runtime.abort_goal_generation(self.goal_id);
        }
    }

    let guard = AgentSseDisconnectGuard {
        runtime: runtime_for_guard,
        goal_id,
        cancel: cancel_for_guard,
    };
    let stream = futures_util::stream::unfold((rx, guard), |(mut receiver, guard)| async move {
        let evt = receiver.recv().await?;
        let json = serde_json::to_string(&evt).unwrap_or_default();
        Some((
            Ok::<Event, Infallible>(Event::default().data(json)),
            (receiver, guard),
        ))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response()
}

async fn handle_remote_live_chat_events(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Json(batch): Json<RemoteLiveChatEventsBatch>,
) -> MeshApiResult<BundleSyncAck> {
    inner.ingest_remote_live_chat_events(&peer.node_id, batch);
    Ok(Json(BundleSyncAck { synced: true }))
}

async fn handle_mesh_get_live_streams(
    State(inner): State<Arc<MeshInner>>,
) -> MeshApiResult<Vec<ActiveChatStreamSnapshot>> {
    Ok(Json(inner.list_active_chat_streams()))
}

async fn handle_remote_abort(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    req: Option<Json<RemoteAbortRequest>>,
) -> MeshApiResult<RemoteAbortResponse> {
    let goal_id = req.and_then(|Json(r)| r.goal_id);
    if !inner.peer_allows_workspace_sync(&peer.node_id) {
        let Some(gid) = goal_id else {
            return Err(mesh_err(
                StatusCode::FORBIDDEN,
                "compute-only peer cannot abort all local chats",
            ));
        };
        let owns_goal = inner
            .remote_compute_goal_owners
            .lock()
            .ok()
            .is_some_and(|g| g.get(&gid) == Some(&peer.node_id));
        if !owns_goal {
            return Err(mesh_err(
                StatusCode::FORBIDDEN,
                "compute-only peer can only abort its own active remote chat",
            ));
        }
        let aborted = inner.runtime.abort_goal_generation(gid);
        return Ok(Json(RemoteAbortResponse { aborted }));
    }
    let mesh = crate::MeshManager { inner };
    let aborted = mesh
        .abort_chat_for_goal_from_peer(goal_id, Some(&peer.node_id))
        .await;
    Ok(Json(RemoteAbortResponse { aborted }))
}

async fn handle_remote_subtask(
    State(inner): State<Arc<MeshInner>>,
    Extension(_peer): Extension<AuthenticatedPeer>,
    Json(req): Json<RemoteSubtaskRequest>,
) -> Response {
    let Ok(cfg) = inner.runtime.node_config() else {
        return mesh_err(StatusCode::INTERNAL_SERVER_ERROR, "node config error").into_response();
    };
    if !cfg.idle_policy.share_enabled {
        return mesh_err(
            StatusCode::FORBIDDEN,
            "Share Idle Compute is currently paused on this worker",
        )
        .into_response();
    }

    let (tx, rx) = mpsc::unbounded_channel::<RemoteSubtaskSseEvent>();
    let client_cancel = CancellationToken::new();
    let worker_client_cancel = client_cancel.clone();
    let runtime = inner.runtime.clone();
    let responder_node_id = cfg.node_id.to_string();
    let responder_display_name = cfg.display_name;
    let use_structured_tools = !req.messages.is_empty() || !req.tools.is_empty();

    if use_structured_tools {
        let agent_messages = if !req.messages.is_empty() {
            req.messages
        } else {
            let sys = req
                .system_prompt
                .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
            vec![
                AgentChatMessage::system(sys),
                AgentChatMessage::user(req.prompt),
            ]
        };
        let tools_opt = (!req.tools.is_empty()).then_some(req.tools);

        tokio::spawn(async move {
            let tx_delta = tx.clone();
            let res = runtime
                .execute_preemptible_subtask_with_tools(
                    req.task_id,
                    req.lease_id,
                    &agent_messages,
                    tools_opt.as_deref(),
                    ChatCompletionOptions::new()
                        .with_model_hint(req.model_id)
                        .with_temperature(req.temperature)
                        .with_max_tokens(req.max_tokens)
                        .with_thinking(req.thinking_level)
                        .with_thought_budget(req.thought_budget_tokens)
                        .with_cancel(Some(worker_client_cancel)),
                    move |delta| {
                        let _ = tx_delta.send(RemoteSubtaskSseEvent::Delta {
                            delta: delta.to_string(),
                        });
                    },
                )
                .await;

            match res {
                Ok(PreemptibleToolCompletionOutcome::Completed(out)) => {
                    let _ = tx.send(RemoteSubtaskSseEvent::Completed {
                        payload: RemoteChatDonePayload {
                            content: out.content,
                            tokens_generated: out.tokens_generated,
                            tok_per_sec: out.tok_per_sec,
                            model_id: out.model_id,
                            responder_node_id,
                            responder_display_name,
                            tool_calls: out.tool_calls,
                            prompt_tokens: out.prompt_tokens,
                            prefill_ms: out.prefill_ms,
                            truncated: out.truncated,
                        },
                    });
                }
                Ok(PreemptibleToolCompletionOutcome::Yielded(event)) => {
                    let _ = tx.send(RemoteSubtaskSseEvent::Yielded { event });
                }
                Err(err) => {
                    let _ = tx.send(RemoteSubtaskSseEvent::Error {
                        error: err.to_string(),
                    });
                }
            }
        });
    } else {
        let sys = req
            .system_prompt
            .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
        let messages = vec![
            ChatMessageInput::text("system", sys),
            ChatMessageInput::text("user", req.prompt),
        ];

        tokio::spawn(async move {
            let tx_delta = tx.clone();
            let res = runtime
                .execute_preemptible_subtask(
                    req.task_id,
                    req.lease_id,
                    &messages,
                    ChatCompletionOptions::new()
                        .with_model_hint(req.model_id)
                        .with_temperature(req.temperature)
                        .with_max_tokens(req.max_tokens)
                        .with_thinking(req.thinking_level)
                        .with_thought_budget(req.thought_budget_tokens)
                        .with_cancel(Some(worker_client_cancel)),
                    move |delta| {
                        let _ = tx_delta.send(RemoteSubtaskSseEvent::Delta {
                            delta: delta.to_string(),
                        });
                    },
                )
                .await;

            match res {
                Ok(PreemptibleCompletionOutcome::Completed(out)) => {
                    let _ = tx.send(RemoteSubtaskSseEvent::Completed {
                        payload: RemoteChatDonePayload {
                            content: out.content,
                            tokens_generated: out.tokens_generated,
                            tok_per_sec: out.tok_per_sec,
                            model_id: out.model_id,
                            responder_node_id,
                            responder_display_name,
                            tool_calls: Vec::new(),
                            prompt_tokens: out.prompt_tokens,
                            prefill_ms: out.prefill_ms,
                            truncated: out.truncated,
                        },
                    });
                }
                Ok(PreemptibleCompletionOutcome::Yielded(event)) => {
                    let _ = tx.send(RemoteSubtaskSseEvent::Yielded { event });
                }
                Err(err) => {
                    let _ = tx.send(RemoteSubtaskSseEvent::Error {
                        error: err.to_string(),
                    });
                }
            }
        });
    }

    struct SseDisconnectGuard {
        cancel: CancellationToken,
    }
    impl Drop for SseDisconnectGuard {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    let guard = SseDisconnectGuard {
        cancel: client_cancel,
    };
    let stream = futures_util::stream::unfold((rx, guard), |(mut receiver, guard)| async move {
        let evt = receiver.recv().await?;
        let json = serde_json::to_string(&evt).unwrap_or_default();
        Some((
            Ok::<Event, Infallible>(Event::default().data(json)),
            (receiver, guard),
        ))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response()
}

async fn handle_remote_yield(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Json(event): Json<YieldEvent>,
) -> MeshApiResult<YieldAckResponse> {
    if event.worker_node_id != peer.node_id {
        return Err(mesh_err(
            StatusCode::FORBIDDEN,
            "yield event worker_node_id does not match authenticated mTLS client certificate",
        ));
    }
    let _ = NodeLifecycleState::ActiveUser;
    inner.record_yield_event(event);
    Ok(Json(YieldAckResponse { recorded: true }))
}

async fn handle_list_model_blobs(
    State(inner): State<Arc<MeshInner>>,
) -> MeshApiResult<Vec<LanCachedModelBlob>> {
    Ok(Json(inner.list_shareable_local_blobs()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleSyncAck {
    pub synced: bool,
}

async fn handle_remote_exec_rpc(
    State(inner): State<Arc<MeshInner>>,
    Json(req): Json<RemoteExecRpcRequest>,
) -> MeshApiResult<RemoteExecRpcResponse> {
    let out = execute_local_exec_rpc(&inner, req)
        .await
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(out))
}

async fn handle_mesh_get_goal_bundle(
    State(inner): State<Arc<MeshInner>>,
    Path(goal_id): Path<Uuid>,
) -> MeshApiResult<GoalDetailBundle> {
    let bundle = inner
        .runtime
        .store()
        .get_goal_bundle(goal_id)
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| mesh_err(StatusCode::NOT_FOUND, format!("goal {goal_id} not found")))?;
    Ok(Json(bundle))
}

async fn handle_mesh_sync_goal_bundle(
    State(inner): State<Arc<MeshInner>>,
    Json(bundle): Json<GoalDetailBundle>,
) -> MeshApiResult<BundleSyncAck> {
    let goal_id = bundle.goal.id;
    inner
        .runtime
        .store()
        .sync_goal_bundle(&bundle)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    inner.publish_live_chat_event(MeshLiveChatEvent::BundleSynced { goal_id }, false);
    Ok(Json(BundleSyncAck { synced: true }))
}

async fn handle_mesh_sync_goal_read_state(
    State(inner): State<Arc<MeshInner>>,
    Json(payload): Json<GoalReadStateSyncPayload>,
) -> MeshApiResult<BundleSyncAck> {
    let mut synced_any = false;
    for entry in payload.entries {
        let advanced = inner
            .runtime
            .store()
            .merge_goal_read_state(entry.goal_id, entry.last_read_at)
            .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
        if advanced {
            synced_any = true;
            inner.publish_live_chat_event(
                MeshLiveChatEvent::ReadStateUpdated {
                    goal_id: entry.goal_id,
                    last_read_at: entry.last_read_at,
                },
                false,
            );
        }
    }
    Ok(Json(BundleSyncAck { synced: synced_any }))
}

async fn handle_mesh_dismiss_notifications(
    State(inner): State<Arc<MeshInner>>,
    Json(payload): Json<NotificationDismissPayload>,
) -> MeshApiResult<BundleSyncAck> {
    let sanitized: Vec<String> = payload
        .keys
        .into_iter()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty() && k.len() <= 128)
        .take(32)
        .collect();
    let any = !sanitized.is_empty();
    if any {
        let _ = inner.notification_dismiss_tx.send(sanitized);
    }
    Ok(Json(BundleSyncAck { synced: any }))
}

async fn handle_mesh_delete_goal(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Path(goal_id): Path<Uuid>,
) -> MeshApiResult<BundleSyncAck> {
    let mesh = crate::MeshManager {
        inner: Arc::clone(&inner),
    };
    let _ = mesh
        .abort_chat_for_goal_from_peer(Some(goal_id), Some(&peer.node_id))
        .await;
    let deleted = inner
        .runtime
        .store()
        .delete_goal(goal_id)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    inner.invalidate_cached_agent_transcript(goal_id);
    if deleted {
        inner.publish_live_chat_event(MeshLiveChatEvent::BundleSynced { goal_id }, false);
    }
    Ok(Json(BundleSyncAck { synced: true }))
}

async fn handle_mesh_resolve_permission_approval(
    State(inner): State<Arc<MeshInner>>,
    Path(approval_id): Path<Uuid>,
    Json(req): Json<ResolvePermissionApprovalMeshRequest>,
) -> MeshApiResult<PermissionApproval> {
    let mesh = crate::MeshManager { inner };
    let resolved = mesh
        .resolve_permission_approval_local(approval_id, req.status)
        .await
        .map_err(|e| match e {
            SymphonyError::NotFound(_) => mesh_err(StatusCode::NOT_FOUND, e),
            SymphonyError::Validation(_) => mesh_err(StatusCode::BAD_REQUEST, e),
            other => mesh_err(StatusCode::INTERNAL_SERVER_ERROR, other),
        })?;
    Ok(Json(resolved))
}

async fn handle_mesh_list_delegations(
    State(inner): State<Arc<MeshInner>>,
) -> MeshApiResult<Vec<ActiveDelegationView>> {
    let orch = inner.ensure_orchestrator();
    Ok(Json(orch.list_active_delegations()))
}

async fn handle_mesh_sync_automation_bundle(
    State(inner): State<Arc<MeshInner>>,
    Json(bundle): Json<AutomationSyncBundle>,
) -> MeshApiResult<BundleSyncAck> {
    let automation_id = bundle.automation.id;
    let changed = inner
        .runtime
        .store()
        .sync_automation_bundle(&bundle)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    if changed {
        if let Some(delegate) = inner.automation_delegate.get() {
            delegate.notify_automation_synced(automation_id);
        }
    }
    Ok(Json(BundleSyncAck { synced: changed }))
}

async fn handle_mesh_get_automation_bundle(
    State(inner): State<Arc<MeshInner>>,
    Path(automation_id): Path<Uuid>,
) -> MeshApiResult<AutomationSyncBundle> {
    let bundle = inner
        .runtime
        .store()
        .get_automation_bundle(automation_id)
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| {
            mesh_err(
                StatusCode::NOT_FOUND,
                format!("automation {automation_id} not found"),
            )
        })?;
    Ok(Json(bundle))
}

async fn handle_mesh_delete_automation(
    State(inner): State<Arc<MeshInner>>,
    Path(automation_id): Path<Uuid>,
) -> MeshApiResult<BundleSyncAck> {
    if let Some(delegate) = inner.automation_delegate.get() {
        let _ = delegate.cancel_local_automation(automation_id).await;
    }
    let deleted = inner
        .runtime
        .store()
        .delete_automation(automation_id)
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    if let Some(delegate) = inner.automation_delegate.get() {
        delegate.notify_automation_deleted(automation_id);
    }
    Ok(Json(BundleSyncAck { synced: deleted }))
}

async fn handle_mesh_run_automation(
    State(inner): State<Arc<MeshInner>>,
    Path(automation_id): Path<Uuid>,
) -> MeshApiResult<AutomationRun> {
    let delegate = inner.automation_delegate.get().ok_or_else(|| {
        mesh_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "automation scheduler is not active on this node",
        )
    })?;
    let run = delegate
        .trigger_local_automation(automation_id, AutomationTriggerSource::Manual)
        .await
        .map_err(|e| match e {
            SymphonyError::NotFound(_) => mesh_err(StatusCode::NOT_FOUND, e),
            SymphonyError::Validation(_) => mesh_err(StatusCode::BAD_REQUEST, e),
            other => mesh_err(StatusCode::INTERNAL_SERVER_ERROR, other),
        })?;
    Ok(Json(run))
}

async fn handle_mesh_cancel_automation(
    State(inner): State<Arc<MeshInner>>,
    Path(automation_id): Path<Uuid>,
) -> MeshApiResult<RemoteAutomationCancelResponse> {
    let delegate = inner.automation_delegate.get().ok_or_else(|| {
        mesh_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "automation scheduler is not active on this node",
        )
    })?;
    let cancelled = delegate
        .cancel_local_automation(automation_id)
        .await
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(RemoteAutomationCancelResponse { cancelled }))
}

async fn handle_mesh_remote_active_automation_runs(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Json(payload): Json<RemoteActiveAutomationRunsPayload>,
) -> MeshApiResult<BundleSyncAck> {
    inner.reconcile_peer_active_automation_runs(&peer.node_id, payload.runs);
    Ok(Json(BundleSyncAck { synced: true }))
}

async fn handle_mesh_get_workspace_memories(
    State(inner): State<Arc<MeshInner>>,
    Path(workspace_id): Path<Uuid>,
) -> MeshApiResult<WorkspaceMemorySyncBundle> {
    let bundle = inner
        .runtime
        .store()
        .get_workspace_memory_bundle(workspace_id)
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| {
            mesh_err(
                StatusCode::NOT_FOUND,
                format!("workspace memories {workspace_id} not found"),
            )
        })?;
    Ok(Json(bundle))
}

async fn handle_mesh_sync_workspace_memories(
    State(inner): State<Arc<MeshInner>>,
    Path(workspace_id): Path<Uuid>,
    Json(mut bundle): Json<WorkspaceMemorySyncBundle>,
) -> MeshApiResult<BundleSyncAck> {
    bundle.workspace_id = workspace_id;
    let local_node_id = inner.runtime.node_config().ok().map(|c| c.node_id);
    let merged = inner
        .runtime
        .store()
        .merge_remote_workspace_memories(&bundle, local_node_id.as_ref())
        .map_err(|e| mesh_err(StatusCode::BAD_REQUEST, e))?;
    if merged > 0 {
        inner.notify_workspace_memories_updated(workspace_id);
    }
    Ok(Json(BundleSyncAck { synced: merged > 0 }))
}

#[derive(Debug, Deserialize)]
struct MeshPermissionsQuery {
    #[serde(default)]
    workspace_id: Option<Uuid>,
}

async fn handle_mesh_get_permissions(
    State(inner): State<Arc<MeshInner>>,
    Query(q): Query<MeshPermissionsQuery>,
) -> MeshApiResult<PermissionSyncBundle> {
    let bundle = inner
        .runtime
        .store()
        .get_permission_sync_bundle(q.workspace_id)
        .map_err(|e| mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| {
            let scope_label = q
                .workspace_id
                .map(|id| format!("workspace {id}"))
                .unwrap_or_else(|| "global".to_string());
            mesh_err(
                StatusCode::NOT_FOUND,
                format!("permissions for {scope_label} not found"),
            )
        })?;
    Ok(Json(bundle))
}

async fn handle_mesh_sync_permissions(
    State(inner): State<Arc<MeshInner>>,
    Extension(peer): Extension<AuthenticatedPeer>,
    Json(bundle): Json<PermissionSyncBundle>,
) -> MeshApiResult<BundleSyncAck> {
    let local_node_id = inner.runtime.node_config().ok().map(|c| c.node_id);
    let merged = inner
        .runtime
        .store()
        .merge_remote_permissions(&bundle, Some(&peer.node_id), local_node_id.as_ref())
        .map_err(|e| match e {
            SymphonyError::Validation(_) => mesh_err(StatusCode::FORBIDDEN, e),
            other => mesh_err(StatusCode::BAD_REQUEST, other),
        })?;
    if merged > 0 {
        inner.notify_permissions_updated(bundle.workspace_id);
    }
    Ok(Json(BundleSyncAck { synced: merged > 0 }))
}

#[derive(Debug, Deserialize)]
struct MeshCheckpointDiffQuery {
    file_path: String,
}

async fn handle_mesh_get_checkpoint_diff(
    State(inner): State<Arc<MeshInner>>,
    Path(checkpoint_id): Path<Uuid>,
    Query(query): Query<MeshCheckpointDiffQuery>,
) -> MeshApiResult<CheckpointDiffResponse> {
    let store = inner.runtime.store().clone();
    let data_dir = inner.runtime.paths().data_dir.clone();
    let file_path = query.file_path;
    let res = tokio::task::spawn_blocking(move || {
        crate::checkpoints::load_local_checkpoint_file_diff(
            &store,
            &data_dir,
            checkpoint_id,
            &file_path,
        )
    })
    .await
    .map_err(|e| {
        mesh_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("diff task panicked: {e}"),
        )
    })?
    .map_err(|e| match e {
        SymphonyError::NotFound(_) => mesh_err(StatusCode::NOT_FOUND, e),
        SymphonyError::Validation(_) => mesh_err(StatusCode::BAD_REQUEST, e),
        other => mesh_err(StatusCode::INTERNAL_SERVER_ERROR, other),
    })?;
    Ok(Json(res))
}

async fn handle_mesh_undo_checkpoint(
    State(inner): State<Arc<MeshInner>>,
    Json(scope): Json<UndoCheckpointScope>,
) -> MeshApiResult<UndoCheckpointResult> {
    let mesh = crate::MeshManager {
        inner: Arc::clone(&inner),
    };
    let res = mesh
        .undo_change_checkpoint(scope)
        .await
        .map_err(|e| match e {
            SymphonyError::NotFound(_) => mesh_err(StatusCode::NOT_FOUND, e),
            SymphonyError::Validation(_) => mesh_err(StatusCode::BAD_REQUEST, e),
            SymphonyError::Network(_) => mesh_err(StatusCode::SERVICE_UNAVAILABLE, e),
            other => mesh_err(StatusCode::INTERNAL_SERVER_ERROR, other),
        })?;
    Ok(Json(res))
}

async fn handle_get_model_blob(
    State(inner): State<Arc<MeshInner>>,
    Path(sha256): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(cfg) = inner.runtime.node_config() else {
        return mesh_err(StatusCode::INTERNAL_SERVER_ERROR, "node config error").into_response();
    };
    if !cfg.idle_policy.share_enabled || !cfg.capabilities.contains(&NodeCapability::LanModelCache)
    {
        return mesh_err(
            StatusCode::FORBIDDEN,
            "LAN Model Cache sharing is disabled on this peer",
        )
        .into_response();
    }

    let Some(model) = inner
        .runtime
        .store()
        .get_installed_model_by_sha256(&sha256)
        .ok()
        .flatten()
    else {
        return mesh_err(StatusCode::NOT_FOUND, "GGUF blob not found on this peer").into_response();
    };

    let mut file = match tokio::fs::File::open(&model.file_path).await {
        Ok(f) => f,
        Err(e) => {
            return mesh_err(
                StatusCode::NOT_FOUND,
                format!("GGUF file missing on disk: {e}"),
            )
            .into_response();
        }
    };

    let total_size = match file.metadata().await {
        Ok(m) => m.len(),
        Err(e) => {
            return mesh_err(StatusCode::INTERNAL_SERVER_ERROR, e).into_response();
        }
    };

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        "content-type",
        HeaderValue::from_static("application/octet-stream"),
    );
    resp_headers.insert("accept-ranges", HeaderValue::from_static("bytes"));
    if let Ok(hv) = HeaderValue::from_str(&model.sha256) {
        resp_headers.insert("x-checksum-sha256", hv);
    }

    // Parse optional `Range: bytes=<start>-<end>` header for resumable LAN transfers.
    if let Some(range_raw) = headers.get("range").and_then(|v| v.to_str().ok()) {
        if let Some((start, end_inclusive)) = parse_byte_range(range_raw, total_size) {
            if start >= total_size {
                if let Ok(cr) = HeaderValue::from_str(&format!("bytes */{total_size}")) {
                    resp_headers.insert("content-range", cr);
                }
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    resp_headers,
                    Body::empty(),
                )
                    .into_response();
            }

            let length = end_inclusive.saturating_sub(start) + 1;
            if file.seek(SeekFrom::Start(start)).await.is_err() {
                return mesh_err(StatusCode::INTERNAL_SERVER_ERROR, "file seek failed")
                    .into_response();
            }

            if let Ok(cl) = HeaderValue::from_str(&length.to_string()) {
                resp_headers.insert("content-length", cl);
            }
            if let Ok(cr) =
                HeaderValue::from_str(&format!("bytes {start}-{end_inclusive}/{total_size}"))
            {
                resp_headers.insert("content-range", cr);
            }

            let reader = ReaderStream::with_capacity(file.take(length), 256 * 1024);
            return (
                StatusCode::PARTIAL_CONTENT,
                resp_headers,
                Body::from_stream(reader),
            )
                .into_response();
        }
    }

    if let Ok(cl) = HeaderValue::from_str(&total_size.to_string()) {
        resp_headers.insert("content-length", cl);
    }
    let reader = ReaderStream::with_capacity(file, 256 * 1024);
    (StatusCode::OK, resp_headers, Body::from_stream(reader)).into_response()
}

fn parse_byte_range(header: &str, total_size: u64) -> Option<(u64, u64)> {
    if total_size == 0 {
        return Some((0, 0));
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    if start >= total_size {
        return Some((start, total_size));
    }
    let end = if end_s.trim().is_empty() {
        total_size - 1
    } else {
        end_s.trim().parse::<u64>().ok()?.min(total_size - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

/// Formats a `reqwest::Error` with its full `std::error::Error::source()` chain so TCP connect,
/// TLS handshake, HTTP/2, and timeout root causes are preserved instead of only the opaque
/// `"error sending request for url (...)"` top-level wrapper.
pub fn format_reqwest_error(err: &reqwest::Error) -> String {
    use std::error::Error as _;

    let mut parts = vec![err.to_string()];
    let mut current = err.source();
    while let Some(src) = current {
        let msg = src.to_string();
        if !msg.is_empty() && parts.last() != Some(&msg) {
            parts.push(msg);
        }
        current = src.source();
    }
    parts.join(": ")
}

/// Builds an HTTP/2-enabled mTLS 1.3 `reqwest::Client` pinned to `identity`'s Mesh Root CA
/// and resolving `peer_dns` (or `localhost` when probing static IPs) to `peer_addr`.
pub fn build_mtls_http_client(
    identity: &NodeIdentity,
    peer_id: Option<&NodeId>,
    peer_addr: SocketAddr,
) -> Result<(reqwest::Client, String)> {
    let tls_cfg = identity.build_mtls_client_config()?;
    let sni_host = peer_id
        .map(NodeIdentity::peer_dns_name)
        .unwrap_or_else(|| "localhost".to_string());
    let base_url = format!("https://{sni_host}:{}", peer_addr.port());

    let client = reqwest::Client::builder()
        .no_proxy()
        .use_preconfigured_tls((*tls_cfg).clone())
        .resolve(&sni_host, peer_addr)
        .connect_timeout(Duration::from_secs(6))
        .tcp_keepalive(Some(Duration::from_secs(15)))
        .http2_keep_alive_interval(Some(Duration::from_secs(15)))
        .http2_keep_alive_timeout(Duration::from_secs(10))
        .http2_keep_alive_while_idle(true)
        .build()
        .map_err(|e| SymphonyError::Network(format!("mTLS HTTP client build error: {e}")))?;

    Ok((client, base_url))
}

/// Builds a TLS 1.3 `reqwest::Client` used strictly for `/mesh/v1/pair/join`.
pub fn build_pairing_http_client(
    expected_mesh_fingerprint: Option<String>,
    target_addr: SocketAddr,
) -> Result<(reqwest::Client, String)> {
    let tls_cfg = build_pairing_tls_client_config(expected_mesh_fingerprint)?;
    let base_url = format!("https://localhost:{}", target_addr.port());

    let client = reqwest::Client::builder()
        .no_proxy()
        .use_preconfigured_tls((*tls_cfg).clone())
        .resolve("localhost", target_addr)
        .connect_timeout(Duration::from_secs(6))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| SymphonyError::Network(format!("pairing TLS client build error: {e}")))?;

    Ok((client, base_url))
}

/// Opens a mutual TLS 1.3 WebSocket (`/mesh/v1/ws`) to a paired peer, exchanges
/// `AnnounceCapabilities` and `Ping`/`Pong`, and returns `(peer_manifest, rtt_ms)`.
pub async fn probe_mtls_websocket_roundtrip(
    identity: &NodeIdentity,
    peer_id: &NodeId,
    peer_addr: SocketAddr,
    local_manifest: SignedCapabilityManifest,
) -> Result<(Option<SignedCapabilityManifest>, u32)> {
    let mut ws_tls = (*identity.build_mtls_client_config()?).clone();
    // RFC 6455 WebSocket upgrade runs over HTTP/1.1 ALPN inside TLS 1.3.
    ws_tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let connector = TlsConnector::from(Arc::new(ws_tls));

    let sni_host = NodeIdentity::peer_dns_name(peer_id);
    let server_name = ServerName::try_from(sni_host.clone())
        .map_err(|e| SymphonyError::Crypto(format!("invalid peer SNI: {e}")))?;

    let started = Instant::now();
    let tcp = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(peer_addr))
        .await
        .map_err(|_| SymphonyError::Network(format!("WebSocket TCP timeout to {peer_addr}")))?
        .map_err(|e| SymphonyError::Network(format!("WebSocket TCP connect failed: {e}")))?;
    let _ = tcp.set_nodelay(true);

    let tls_stream =
        tokio::time::timeout(Duration::from_secs(4), connector.connect(server_name, tcp))
            .await
            .map_err(|_| SymphonyError::Network("WebSocket mTLS handshake timeout".into()))?
            .map_err(|e| SymphonyError::Crypto(format!("WebSocket mTLS handshake failed: {e}")))?;

    let ws_url = format!("wss://{sni_host}:{}/mesh/v1/ws", peer_addr.port());
    let (mut ws_stream, _) = tokio_tungstenite::client_async(ws_url, tls_stream)
        .await
        .map_err(|e| SymphonyError::Network(format!("WebSocket upgrade failed: {e}")))?;

    let announce_json =
        serde_json::to_string(&MeshRpcMessage::AnnounceCapabilities(local_manifest))?;
    ws_stream
        .send(ClientWsMessage::Text(announce_json))
        .await
        .map_err(|e| SymphonyError::Network(format!("WebSocket send announce failed: {e}")))?;

    let ping_sent = Instant::now();
    let ping_json = serde_json::to_string(&MeshRpcMessage::Ping {
        sent_at: Utc::now(),
    })?;
    ws_stream
        .send(ClientWsMessage::Text(ping_json))
        .await
        .map_err(|e| SymphonyError::Network(format!("WebSocket send ping failed: {e}")))?;

    let mut peer_manifest = None;
    let mut rtt_ms = started.elapsed().as_millis() as u32;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let next_msg = tokio::time::timeout(Duration::from_millis(1500), ws_stream.next()).await;
        let Ok(Some(Ok(frame))) = next_msg else {
            break;
        };
        if let ClientWsMessage::Text(txt) = frame {
            if let Ok(rpc) = serde_json::from_str::<MeshRpcMessage>(&txt) {
                match rpc {
                    MeshRpcMessage::AnnounceCapabilities(signed) => {
                        if verify_signed_manifest(&signed).is_ok() {
                            peer_manifest = Some(signed);
                        }
                    }
                    MeshRpcMessage::Pong { .. } => {
                        rtt_ms = ping_sent.elapsed().as_millis().max(1) as u32;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    let _ = ws_stream.close(None).await;
    Ok((peer_manifest, rtt_ms))
}
