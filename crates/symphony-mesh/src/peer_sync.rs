use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::stream::{self, StreamExt};
use rustls::pki_types::ServerName;
use symphony_core::crypto::{
    build_pairing_tls_client_config, sha256_hex, verify_signed_manifest, NodeIdentity,
    PairingTicket,
};
use symphony_core::domain::{
    smooth_tok_per_sec, ActiveAutomationRunSnapshot, AutomationRun, AutomationSyncBundle,
    AutomationSyncDigest, CapabilityManifest, ComputeTelemetry, ConductorWeights, CpuArch,
    GoalDetailBundle, IdlePolicyConfig, NodeId, NodeLifecycleState, OsFamily, PeerSyncScope,
    PlatformTarget, RegisteredWorkspace, SharedExternalProvider, WorkspaceMemorySyncBundle,
    WorkspaceMemorySyncDigest,
};
use symphony_core::permissions::{PermissionSyncBundle, PermissionSyncDigest};
use symphony_core::protocol::{SignedCapabilityManifest, YieldEvent, DEFAULT_MESH_PORT};
use symphony_core::store::PairedPeerRecord;
use symphony_core::{Result, SymphonyError};
use symphony_inference::SupervisorState;
use symphony_orchestrator::{elect_conductor, ElectionCandidate, OrchestratorEngine};
use tokio::net::{lookup_host, TcpStream};
use tokio_rustls::TlsConnector;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::orchestrator_bridge;
use crate::transport::{format_reqwest_error, DelegateTicketRequest};
use crate::{
    build_local_txt_record, build_mtls_http_client, build_pairing_http_client,
    detect_primary_lan_ip, probe_mtls_websocket_roundtrip, AbortedGoalRecord,
    ActiveChatStreamSnapshot, AutomationSyncDelegate, ChatSyncDigest, ElectedConductorView,
    FleetLocalNodeView, FleetOverviewSnapshot, GoalReadStateEntry, GoalReadStateSyncPayload,
    IdleSharePreset, JoinAuthMethod, JoinMeshRequest, LanCachedModelBlob, LivePeerEntry, MeshInner,
    MeshLiveChatEvent, MeshManager, NodeAnnouncementBundle, PairJoinRequest, PairJoinResponse,
    PairedPeerStatusView, PairingTicketWithQr, RemoteActiveAutomationRunsPayload,
    RemoteAutomationCancelResponse, RemoteLiveChatEventsBatch,
};

const ABORTED_GOAL_GRACE_WINDOW: Duration = Duration::from_secs(8);

impl MeshInner {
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
                let advertised_ctx = self.runtime.resolve_effective_context(chosen);
                (
                    Some(chosen.model_id.clone()),
                    chosen.param_billions,
                    advertised_ctx,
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
            let installed = self
                .runtime
                .store()
                .list_installed_models()
                .unwrap_or_default();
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
            .map(
                |(goal_id, updated_at, message_count, last_read_at)| ChatSyncDigest {
                    goal_id,
                    updated_at,
                    message_count,
                    last_read_at,
                },
            )
            .collect()
    }

    pub(crate) fn peer_sync_scope(&self, peer_id: &NodeId) -> PeerSyncScope {
        self.runtime
            .store()
            .get_peer_sync_scope(peer_id)
            .ok()
            .flatten()
            .unwrap_or(PeerSyncScope::ComputeAndWorkspaces)
    }

    pub(crate) fn peer_allows_workspace_sync(&self, peer_id: &NodeId) -> bool {
        self.peer_sync_scope(peer_id).allows_workspaces()
    }

    pub(crate) fn online_workspace_sync_peers(&self) -> Vec<(NodeId, SocketAddr)> {
        self.live_peers
            .read()
            .map(|g| {
                g.values()
                    .filter(|p| {
                        p.online
                            && p.remote_sync_scope.allows_workspaces()
                            && self.peer_allows_workspace_sync(&p.node_id)
                    })
                    .map(|p| (p.node_id.clone(), p.endpoint))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) async fn broadcast_goal_bundle(&self, goal_id: Uuid) {
        let Ok(Some(bundle)) = self.runtime.store().get_goal_bundle(goal_id) else {
            return;
        };
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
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

    pub(crate) async fn broadcast_goal_read_states(&self, entries: Vec<GoalReadStateEntry>) {
        if entries.is_empty() {
            return;
        }
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();
        if peers.is_empty() {
            return;
        }

        let payload = GoalReadStateSyncPayload { entries };
        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/goals/read-state"))
                        .timeout(Duration::from_secs(4))
                        .json(&payload)
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn broadcast_notification_dismiss(&self, keys: Vec<String>) {
        let sanitized: Vec<String> = keys
            .into_iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty() && k.len() <= 128)
            .take(32)
            .collect();
        if sanitized.is_empty() {
            return;
        }
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();
        if peers.is_empty() {
            return;
        }

        let payload = crate::transport::NotificationDismissPayload { keys: sanitized };
        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/notifications/dismiss"))
                        .timeout(Duration::from_secs(4))
                        .json(&payload)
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
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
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
            self.invalidate_cached_agent_transcript(*deleted_id);
        }

        let local_deleted_set: BTreeSet<Uuid> = self
            .runtime
            .store()
            .list_deleted_goal_ids()
            .unwrap_or_default()
            .into_iter()
            .collect();

        type ChatDigestState = (DateTime<Utc>, usize, Option<DateTime<Utc>>);

        let local_map: BTreeMap<Uuid, ChatDigestState> = self
            .runtime
            .store()
            .list_chat_digests()
            .unwrap_or_default()
            .into_iter()
            .map(|(id, ts, cnt, read_at)| (id, (ts, cnt, read_at)))
            .collect();

        let mut remote_map: BTreeMap<Uuid, ChatDigestState> = BTreeMap::new();
        for d in remote_digests {
            if local_deleted_set.contains(&d.goal_id) {
                let _ = client
                    .delete(format!("{base_url}/mesh/v1/goals/{}", d.goal_id))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await;
                continue;
            }
            remote_map.insert(d.goal_id, (d.updated_at, d.message_count, d.last_read_at));
            let need_pull = match local_map.get(&d.goal_id) {
                None => true,
                Some((local_ts, local_cnt, _)) => {
                    d.message_count > *local_cnt || d.updated_at > *local_ts
                }
            };
            if need_pull {
                if let Ok(resp) = client
                    .get(format!("{base_url}/mesh/v1/goals/{}", d.goal_id))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(bundle) = resp.json::<GoalDetailBundle>().await {
                            if self.runtime.store().sync_goal_bundle(&bundle).is_ok() {
                                self.publish_live_chat_event(
                                    MeshLiveChatEvent::BundleSynced { goal_id: d.goal_id },
                                    false,
                                );
                            }
                        }
                    }
                }
            } else if let Some(remote_read) = d.last_read_at {
                let local_read = local_map.get(&d.goal_id).and_then(|(_, _, r)| *r);
                if local_read.map_or(true, |lr| remote_read > lr) {
                    if let Ok(true) = self
                        .runtime
                        .store()
                        .merge_goal_read_state(d.goal_id, remote_read)
                    {
                        self.publish_live_chat_event(
                            MeshLiveChatEvent::ReadStateUpdated {
                                goal_id: d.goal_id,
                                last_read_at: remote_read,
                            },
                            false,
                        );
                    }
                }
            }
        }

        let mut read_state_pushes: Vec<GoalReadStateEntry> = Vec::new();
        for (goal_id, (local_ts, local_cnt, local_read)) in local_map {
            if remote_deleted_set.contains(&goal_id) || local_deleted_set.contains(&goal_id) {
                continue;
            }
            let need_push = match remote_map.get(&goal_id) {
                None => true,
                Some((remote_ts, remote_cnt, _)) => {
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
            } else if let Some(lr) = local_read {
                let remote_read = remote_map.get(&goal_id).and_then(|(_, _, r)| *r);
                if remote_read.map_or(true, |rr| lr > rr) {
                    read_state_pushes.push(GoalReadStateEntry {
                        goal_id,
                        last_read_at: lr,
                    });
                }
            }
        }

        if !read_state_pushes.is_empty() {
            let payload = GoalReadStateSyncPayload {
                entries: read_state_pushes,
            };
            let _ = client
                .post(format!("{base_url}/mesh/v1/goals/read-state"))
                .timeout(Duration::from_secs(4))
                .json(&payload)
                .send()
                .await;
        }
    }

    pub(crate) fn build_local_automation_digests(&self) -> Vec<AutomationSyncDigest> {
        self.runtime
            .store()
            .list_automation_digests()
            .unwrap_or_default()
    }

    pub(crate) fn list_local_active_automation_runs(&self) -> Vec<ActiveAutomationRunSnapshot> {
        self.automation_delegate
            .get()
            .map(|d| d.active_local_runs())
            .unwrap_or_default()
    }

    pub(crate) fn reconcile_peer_active_automation_runs(
        &self,
        peer_id: &NodeId,
        runs: Vec<ActiveAutomationRunSnapshot>,
    ) {
        let filtered: Vec<ActiveAutomationRunSnapshot> = runs
            .into_iter()
            .filter(|r| r.owner_node_id == peer_id.as_str())
            .collect();

        let mut changed_ids: BTreeSet<Uuid> = BTreeSet::new();
        if let Ok(mut guard) = self.remote_active_automation_runs.write() {
            let prev = guard.get(peer_id).cloned().unwrap_or_default();
            if prev != filtered {
                for r in &prev {
                    changed_ids.insert(r.automation_id);
                }
                for r in &filtered {
                    changed_ids.insert(r.automation_id);
                }
                if filtered.is_empty() {
                    guard.remove(peer_id);
                } else {
                    guard.insert(peer_id.clone(), filtered);
                }
            }
        }

        if let Some(delegate) = self.automation_delegate.get() {
            for id in changed_ids {
                delegate.notify_automation_synced(id);
            }
        }
    }

    pub(crate) async fn broadcast_automation_bundle(&self, automation_id: Uuid) {
        let Ok(Some(bundle)) = self.runtime.store().get_automation_bundle(automation_id) else {
            return;
        };
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/automations/sync-bundle"))
                        .timeout(Duration::from_secs(4))
                        .json(&bundle)
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn broadcast_automation_deleted(&self, automation_id: Uuid) {
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .delete(format!("{base_url}/mesh/v1/automations/{automation_id}"))
                        .timeout(Duration::from_secs(4))
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn broadcast_active_automation_runs(&self) {
        let runs = self.list_local_active_automation_runs();
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        let payload = RemoteActiveAutomationRunsPayload { runs };
        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/automations/active-runs"))
                        .timeout(Duration::from_secs(4))
                        .json(&payload)
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn reconcile_peer_automations(
        &self,
        peer_id: NodeId,
        endpoint: SocketAddr,
        remote_digests: Vec<AutomationSyncDigest>,
        remote_deleted_ids: Vec<Uuid>,
    ) {
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&peer_id), endpoint)
        else {
            return;
        };

        let remote_deleted_set: BTreeSet<Uuid> = remote_deleted_ids.into_iter().collect();
        for deleted_id in &remote_deleted_set {
            if let Some(delegate) = self.automation_delegate.get() {
                let _ = delegate.cancel_local_automation(*deleted_id).await;
            }
            if let Ok(true) = self.runtime.store().delete_automation(*deleted_id) {
                if let Some(delegate) = self.automation_delegate.get() {
                    delegate.notify_automation_deleted(*deleted_id);
                }
            }
        }

        let local_deleted_set: BTreeSet<Uuid> = self
            .runtime
            .store()
            .list_deleted_automation_ids()
            .unwrap_or_default()
            .into_iter()
            .collect();

        let local_map: BTreeMap<Uuid, AutomationSyncDigest> = self
            .build_local_automation_digests()
            .into_iter()
            .map(|d| (d.automation_id, d))
            .collect();

        let mut remote_map: BTreeMap<Uuid, AutomationSyncDigest> = BTreeMap::new();
        for d in remote_digests {
            if local_deleted_set.contains(&d.automation_id) {
                let _ = client
                    .delete(format!(
                        "{base_url}/mesh/v1/automations/{}",
                        d.automation_id
                    ))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await;
                continue;
            }
            let need_pull = match local_map.get(&d.automation_id) {
                None => true,
                Some(local) => {
                    d.updated_at > local.updated_at
                        || d.run_count > local.run_count
                        || d.latest_run_activity_at > local.latest_run_activity_at
                }
            };
            remote_map.insert(d.automation_id, d.clone());
            if need_pull {
                if let Ok(resp) = client
                    .get(format!(
                        "{base_url}/mesh/v1/automations/{}",
                        d.automation_id
                    ))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(bundle) = resp.json::<AutomationSyncBundle>().await {
                            // Ensure any goal referenced by synced runs exists locally before
                            // inserting runs & checkpoints so FK checks never strip `goal_id`
                            // or skip checkpoints on out-of-order sync.
                            let mut seen_goals = BTreeSet::new();
                            for run in &bundle.runs {
                                let Some(gid) = run.goal_id else { continue };
                                if !seen_goals.insert(gid) {
                                    continue;
                                }
                                let missing_locally =
                                    self.runtime.store().get_goal(gid).ok().flatten().is_none()
                                        && !self
                                            .runtime
                                            .store()
                                            .is_goal_deleted(gid)
                                            .unwrap_or(false);
                                if missing_locally {
                                    if let Ok(g_resp) = client
                                        .get(format!("{base_url}/mesh/v1/goals/{gid}"))
                                        .timeout(Duration::from_secs(4))
                                        .send()
                                        .await
                                    {
                                        if g_resp.status().is_success() {
                                            if let Ok(g_bundle) =
                                                g_resp.json::<GoalDetailBundle>().await
                                            {
                                                let _ = self
                                                    .runtime
                                                    .store()
                                                    .sync_goal_bundle(&g_bundle);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Ok(true) = self.runtime.store().sync_automation_bundle(&bundle) {
                                if let Some(delegate) = self.automation_delegate.get() {
                                    delegate.notify_automation_synced(bundle.automation.id);
                                }
                            }
                        }
                    }
                }
            }
        }

        for (auto_id, local) in local_map {
            if remote_deleted_set.contains(&auto_id) || local_deleted_set.contains(&auto_id) {
                continue;
            }
            let need_push = match remote_map.get(&auto_id) {
                None => true,
                Some(remote) => {
                    local.updated_at > remote.updated_at
                        || local.run_count > remote.run_count
                        || local.latest_run_activity_at > remote.latest_run_activity_at
                }
            };
            if need_push {
                if let Ok(Some(bundle)) = self.runtime.store().get_automation_bundle(auto_id) {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/automations/sync-bundle"))
                        .timeout(Duration::from_secs(4))
                        .json(&bundle)
                        .send()
                        .await;
                }
            }
        }
    }

    pub(crate) fn build_local_workspace_memory_digests(&self) -> Vec<WorkspaceMemorySyncDigest> {
        self.runtime
            .store()
            .list_workspace_memory_digests()
            .unwrap_or_default()
    }

    pub(crate) fn notify_workspace_memories_updated(&self, workspace_id: Uuid) {
        let _ = self.workspace_memory_tx.send(workspace_id);
    }

    pub(crate) async fn broadcast_workspace_memories(&self, workspace_id: Uuid) {
        let Ok(Some(bundle)) = self
            .runtime
            .store()
            .get_workspace_memory_bundle(workspace_id)
        else {
            return;
        };
        if bundle.records.is_empty() {
            return;
        }
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!(
                            "{base_url}/mesh/v1/workspaces/{workspace_id}/memories/sync"
                        ))
                        .timeout(Duration::from_secs(4))
                        .json(&bundle)
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn reconcile_peer_workspace_memories(
        &self,
        peer_id: NodeId,
        endpoint: SocketAddr,
        remote_digests: Vec<WorkspaceMemorySyncDigest>,
    ) {
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&peer_id), endpoint)
        else {
            return;
        };
        let local_node_id = self.runtime.node_config().ok().map(|c| c.node_id);

        let local_map: BTreeMap<Uuid, WorkspaceMemorySyncDigest> = self
            .build_local_workspace_memory_digests()
            .into_iter()
            .map(|d| (d.workspace_id, d))
            .collect();
        let remote_map: BTreeMap<Uuid, WorkspaceMemorySyncDigest> = remote_digests
            .into_iter()
            .map(|d| (d.workspace_id, d))
            .collect();

        let mut all_ws_ids: BTreeSet<Uuid> = BTreeSet::new();
        all_ws_ids.extend(local_map.keys().copied());
        all_ws_ids.extend(remote_map.keys().copied());

        for ws_id in all_ws_ids {
            let local_d = local_map.get(&ws_id);
            let remote_d = remote_map.get(&ws_id);

            if let (Some(l), Some(r)) = (local_d, remote_d) {
                if l.digest_hash == r.digest_hash {
                    continue;
                }
            }

            // Pull remote memories if the remote peer has records for this workspace.
            if remote_d.is_some() {
                if let Ok(resp) = client
                    .get(format!("{base_url}/mesh/v1/workspaces/{ws_id}/memories"))
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(bundle) = resp.json::<WorkspaceMemorySyncBundle>().await {
                            if let Ok(merged) = self
                                .runtime
                                .store()
                                .merge_remote_workspace_memories(&bundle, local_node_id.as_ref())
                            {
                                if merged > 0 {
                                    self.notify_workspace_memories_updated(ws_id);
                                }
                            }
                        }
                    }
                }
            }

            // Push our local bundle if we have records and our post-merge hash still differs from remote.
            if local_d.is_some() {
                let post_merge_hash = self
                    .build_local_workspace_memory_digests()
                    .into_iter()
                    .find(|d| d.workspace_id == ws_id)
                    .map(|d| d.digest_hash);
                let already_matched = matches!(
                    (post_merge_hash.as_deref(), remote_d.map(|r| r.digest_hash.as_str())),
                    (Some(lh), Some(rh)) if lh == rh
                );
                if !already_matched {
                    if let Ok(Some(bundle)) =
                        self.runtime.store().get_workspace_memory_bundle(ws_id)
                    {
                        if !bundle.records.is_empty() {
                            let _ = client
                                .post(format!(
                                    "{base_url}/mesh/v1/workspaces/{ws_id}/memories/sync"
                                ))
                                .timeout(Duration::from_secs(4))
                                .json(&bundle)
                                .send()
                                .await;
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn build_local_permission_digests(&self) -> Vec<PermissionSyncDigest> {
        self.runtime
            .store()
            .list_permission_sync_digests()
            .unwrap_or_default()
    }

    pub(crate) fn notify_permissions_updated(&self, workspace_id: Option<Uuid>) {
        let _ = self.permissions_tx.send(workspace_id);
    }

    pub(crate) fn is_local_workspace_owner(&self, workspace_id: Uuid) -> bool {
        let local_node_id = self.runtime.node_config().ok().map(|c| c.node_id);
        match self.runtime.store().get_workspace(workspace_id) {
            Ok(Some(ws)) => match (&ws.owner_node_id, &local_node_id) {
                (None, _) => true,
                (Some(owner), Some(local)) => owner == local,
                (Some(_), None) => false,
            },
            _ => false,
        }
    }

    pub(crate) fn spawn_broadcast_permissions(self: &Arc<Self>, workspace_id: Option<Uuid>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let inner = Arc::clone(self);
            handle.spawn(async move {
                inner.broadcast_permissions(workspace_id).await;
            });
        }
    }

    pub(crate) async fn broadcast_permissions(&self, workspace_id: Option<Uuid>) {
        if let Some(ws_id) = workspace_id {
            if !self.is_local_workspace_owner(ws_id) {
                return;
            }
        }
        let Ok(Some(bundle)) = self
            .runtime
            .store()
            .get_permission_sync_bundle(workspace_id)
        else {
            return;
        };
        if bundle.rules.is_empty() && bundle.trust_profile.is_none() {
            return;
        }
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let peers = self.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        tokio::spawn(async move {
            for (pid, addr) in peers {
                if let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&pid), addr)
                {
                    let _ = client
                        .post(format!("{base_url}/mesh/v1/permissions/sync"))
                        .timeout(Duration::from_secs(4))
                        .json(&bundle)
                        .send()
                        .await;
                }
            }
        });
    }

    pub(crate) async fn reconcile_peer_permissions(
        &self,
        peer_id: NodeId,
        endpoint: SocketAddr,
        remote_digests: Vec<PermissionSyncDigest>,
    ) {
        let Ok(identity) = self.current_identity() else {
            return;
        };
        let Ok((client, base_url)) = build_mtls_http_client(&identity, Some(&peer_id), endpoint)
        else {
            return;
        };
        let local_node_id = self.runtime.node_config().ok().map(|c| c.node_id);

        let local_map: BTreeMap<Option<Uuid>, PermissionSyncDigest> = self
            .build_local_permission_digests()
            .into_iter()
            .map(|d| (d.workspace_id, d))
            .collect();
        let remote_map: BTreeMap<Option<Uuid>, PermissionSyncDigest> = remote_digests
            .into_iter()
            .map(|d| (d.workspace_id, d))
            .collect();

        let mut all_scopes: BTreeSet<Option<Uuid>> = BTreeSet::new();
        all_scopes.extend(local_map.keys().copied());
        all_scopes.extend(remote_map.keys().copied());

        for scope in all_scopes {
            let local_d = local_map.get(&scope);
            let remote_d = remote_map.get(&scope);

            if let (Some(l), Some(r)) = (local_d, remote_d) {
                if l.digest_hash == r.digest_hash {
                    continue;
                }
            }

            let (can_pull, can_push) = match scope {
                // Global permissions sync bidirectionally via LWW.
                None => (remote_d.is_some(), local_d.is_some()),
                // Workspace permissions are strictly owner-authoritative.
                Some(ws_id) => {
                    let local_ws = self.runtime.store().get_workspace(ws_id).ok().flatten();
                    let is_local_owner = match (&local_ws, &local_node_id) {
                        (Some(ws), _) if ws.owner_node_id.is_none() => true,
                        (Some(ws), Some(local)) => ws.owner_node_id.as_ref() == Some(local),
                        _ => false,
                    };
                    let is_peer_owner = match &local_ws {
                        Some(ws) => ws.owner_node_id.as_ref() == Some(&peer_id),
                        // Unknown workspace locally: allow pulling so merge_remote_permissions can
                        // verify `bundle.workspace.owner_node_id == peer_id`.
                        None => true,
                    };
                    (
                        remote_d.is_some() && !is_local_owner && is_peer_owner,
                        local_d.is_some() && is_local_owner,
                    )
                }
            };

            if can_pull {
                let url = match scope {
                    Some(ws_id) => format!("{base_url}/mesh/v1/permissions?workspace_id={ws_id}"),
                    None => format!("{base_url}/mesh/v1/permissions"),
                };
                if let Ok(resp) = client.get(url).timeout(Duration::from_secs(4)).send().await {
                    if resp.status().is_success() {
                        if let Ok(bundle) = resp.json::<PermissionSyncBundle>().await {
                            if let Ok(merged) = self.runtime.store().merge_remote_permissions(
                                &bundle,
                                Some(&peer_id),
                                local_node_id.as_ref(),
                            ) {
                                if merged > 0 {
                                    self.notify_permissions_updated(scope);
                                }
                            }
                        }
                    }
                }
            }

            if can_push {
                let post_merge_hash = self
                    .build_local_permission_digests()
                    .into_iter()
                    .find(|d| d.workspace_id == scope)
                    .map(|d| d.digest_hash);
                let already_matched = matches!(
                    (post_merge_hash.as_deref(), remote_d.map(|r| r.digest_hash.as_str())),
                    (Some(lh), Some(rh)) if lh == rh
                );
                if !already_matched {
                    if let Ok(Some(bundle)) = self.runtime.store().get_permission_sync_bundle(scope)
                    {
                        if !bundle.rules.is_empty() || bundle.trust_profile.is_some() {
                            let _ = client
                                .post(format!("{base_url}/mesh/v1/permissions/sync"))
                                .timeout(Duration::from_secs(4))
                                .json(&bundle)
                                .send()
                                .await;
                        }
                    }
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

    /// Returns only active chat streams originated and broadcast authoritatively by THIS node
    /// (excluding mirrored remote streams and direct-SSE client mirrors whose workspace host is
    /// the authoritative broadcaster). Used in `/mesh/v1/announce` so peers never echo another
    /// device's stream back to its originator after it has stopped.
    pub(crate) fn list_local_active_chat_streams(&self) -> Vec<ActiveChatStreamSnapshot> {
        let Some(local_id) = self
            .runtime
            .node_config()
            .ok()
            .map(|c| c.node_id.to_string())
        else {
            return Vec::new();
        };
        let sse_owned = self
            .sse_owned_goals
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.active_chat_streams
            .read()
            .map(|g| {
                g.values()
                    .filter(|s| s.origin_node_id == local_id && !sse_owned.contains(&s.goal_id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Records that this node just requested an abort for a remote-originated stream on `remote_origin`,
    /// suppressing stale in-flight live events or announce snapshots from that peer during teardown.
    pub(crate) fn record_remote_goal_aborted(&self, goal_id: Uuid, remote_origin: &str) {
        if let Ok(mut guard) = self.recently_aborted_goals.lock() {
            guard.retain(|_, rec| rec.aborted_at.elapsed() < ABORTED_GOAL_GRACE_WINDOW);
            guard.insert(
                goal_id,
                AbortedGoalRecord {
                    remote_origin: remote_origin.to_string(),
                    aborted_at: Instant::now(),
                    saw_turn_finished: false,
                },
            );
        }
    }

    pub(crate) fn clear_goal_aborted(&self, goal_id: Uuid) {
        if let Ok(mut guard) = self.recently_aborted_goals.lock() {
            guard.remove(&goal_id);
        }
    }

    fn is_remote_goal_recently_aborted(&self, goal_id: Uuid, peer_id: &str) -> bool {
        let Ok(mut guard) = self.recently_aborted_goals.lock() else {
            return false;
        };
        let Some(rec) = guard.get(&goal_id) else {
            return false;
        };
        if rec.aborted_at.elapsed() >= ABORTED_GOAL_GRACE_WINDOW {
            guard.remove(&goal_id);
            return false;
        }
        rec.remote_origin == peer_id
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
                MeshLiveChatEvent::TitleUpdated { .. }
                | MeshLiveChatEvent::BundleSynced { .. }
                | MeshLiveChatEvent::ReadStateUpdated { .. } => {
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

    pub(crate) fn ingest_remote_live_chat_events(
        &self,
        sender_peer_id: &NodeId,
        batch: RemoteLiveChatEventsBatch,
    ) {
        let local_node_id = self
            .runtime
            .node_config()
            .ok()
            .map(|c| c.node_id.to_string());
        let sender_str = sender_peer_id.as_str();

        for bundle in batch.bundles {
            let gid = bundle.goal.id;
            if self.runtime.store().sync_goal_bundle(&bundle).is_ok() {
                self.publish_live_chat_event(
                    MeshLiveChatEvent::BundleSynced { goal_id: gid },
                    false,
                );
            }
        }
        for evt in batch.events {
            let gid = evt.goal_id();
            if matches!(
                evt,
                MeshLiveChatEvent::TitleUpdated { .. }
                    | MeshLiveChatEvent::BundleSynced { .. }
                    | MeshLiveChatEvent::ReadStateUpdated { .. }
            ) {
                self.publish_live_chat_event(evt, false);
                continue;
            }

            // Avoid duplicating events for a goal we are already receiving directly via `/mesh/v1/chat/agent` SSE.
            let owned_by_direct_sse = self
                .sse_owned_goals
                .lock()
                .ok()
                .is_some_and(|g| g.contains(&gid));
            if owned_by_direct_sse {
                continue;
            }

            match &evt {
                MeshLiveChatEvent::TurnStarted { origin_node_id, .. } => {
                    // Only accept TurnStarted authoritatively from its originator, and never our own echoed ID.
                    if origin_node_id != sender_str
                        || local_node_id.as_deref() == Some(origin_node_id.as_str())
                    {
                        continue;
                    }
                    if let Ok(mut aborted) = self.recently_aborted_goals.lock() {
                        if let Some(rec) = aborted.get(&gid) {
                            let expired = rec.aborted_at.elapsed() >= ABORTED_GOAL_GRACE_WINDOW;
                            if !expired && rec.remote_origin == sender_str && !rec.saw_turn_finished
                            {
                                // Stale TurnStarted from the aborted turn before TurnFinished arrived.
                                continue;
                            }
                            // Either expired, from a different peer, or a genuinely new turn after TurnFinished.
                            aborted.remove(&gid);
                        }
                    }
                    self.publish_live_chat_event(evt, false);
                }
                MeshLiveChatEvent::TurnFinished { .. } => {
                    if let Ok(mut aborted) = self.recently_aborted_goals.lock() {
                        if let Some(rec) = aborted.get_mut(&gid) {
                            if rec.remote_origin == sender_str {
                                rec.saw_turn_finished = true;
                            }
                        }
                    }
                    // Do not let a stale TurnFinished from `sender_peer_id` tear down an active stream
                    // currently owned by a different originator (e.g. a brand-new local turn).
                    let owned_by_other_origin = self
                        .active_chat_streams
                        .read()
                        .ok()
                        .and_then(|g| g.get(&gid).map(|s| s.origin_node_id != sender_str))
                        .unwrap_or(false);
                    if owned_by_other_origin {
                        continue;
                    }
                    self.publish_live_chat_event(evt, false);
                }
                _ => {
                    if self.is_remote_goal_recently_aborted(gid, sender_str) {
                        continue;
                    }
                    // Only accept streaming deltas/tool updates for streams actively owned by `sender_peer_id`
                    // so stale trailing deltas after a stop/finish cannot re-trigger generating UI state.
                    let tracked_for_sender = self
                        .active_chat_streams
                        .read()
                        .ok()
                        .and_then(|g| g.get(&gid).map(|s| s.origin_node_id == sender_str))
                        .unwrap_or(false);
                    if !tracked_for_sender {
                        continue;
                    }
                    self.publish_live_chat_event(evt, false);
                }
            }
        }
    }

    pub(crate) fn reconcile_peer_live_streams(
        &self,
        peer_id: &NodeId,
        remote_streams: Vec<ActiveChatStreamSnapshot>,
    ) {
        let local_node_id = self
            .runtime
            .node_config()
            .ok()
            .map(|c| c.node_id.to_string());
        let peer_str = peer_id.as_str();

        // A peer is only authoritative for streams it originated itself; ignore any streams
        // echoed from other devices (or from this local node) so stopped turns never resurrect.
        let authoritative_streams: Vec<ActiveChatStreamSnapshot> = remote_streams
            .into_iter()
            .filter(|s| {
                s.origin_node_id == peer_str
                    && local_node_id.as_deref() != Some(s.origin_node_id.as_str())
            })
            .collect();

        let remote_ids: BTreeSet<Uuid> = authoritative_streams.iter().map(|s| s.goal_id).collect();
        let mut stale_finished: Vec<Uuid> = Vec::new();
        if let Ok(mut map) = self.active_chat_streams.write() {
            let sse_owned = self.sse_owned_goals.lock().ok();
            map.retain(|gid, snap| {
                if snap.origin_node_id == peer_str && !remote_ids.contains(gid) {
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

        for snap in authoritative_streams {
            let gid = snap.goal_id;
            let owned_by_direct_sse = self
                .sse_owned_goals
                .lock()
                .ok()
                .is_some_and(|g| g.contains(&gid));
            if owned_by_direct_sse {
                continue;
            }
            if self.is_remote_goal_recently_aborted(gid, peer_str) {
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

    pub(crate) fn list_shareable_external_providers(&self) -> Vec<SharedExternalProvider> {
        let Ok(policy) = self.runtime.get_external_provider_policy() else {
            return Vec::new();
        };
        if !policy.share_with_lan {
            return Vec::new();
        }
        self.runtime
            .list_external_providers()
            .unwrap_or_default()
            .iter()
            .filter_map(SharedExternalProvider::from_config)
            .collect()
    }

    pub(crate) async fn build_local_announcement(&self) -> Result<NodeAnnouncementBundle> {
        self.build_local_announcement_for_scope(PeerSyncScope::ComputeAndWorkspaces)
            .await
    }

    pub(crate) async fn build_local_announcement_for_scope(
        &self,
        scope: PeerSyncScope,
    ) -> Result<NodeAnnouncementBundle> {
        let cfg = self.runtime.node_config()?;
        let manifest = self.build_local_capability_manifest().await?;
        let signed_manifest = {
            let guard = self
                .credentials
                .read()
                .map_err(|_| SymphonyError::Crypto("credentials lock poisoned".into()))?;
            guard.manifest_signer.sign_manifest(manifest)?
        };
        let include_workspaces = scope.allows_workspaces();
        let deleted_goal_ids = if include_workspaces {
            self.runtime
                .store()
                .list_deleted_goal_ids()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let deleted_automation_ids = if include_workspaces {
            self.runtime
                .store()
                .list_deleted_automation_ids()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let custom_catalog_entries = if include_workspaces {
            self.runtime
                .store()
                .list_custom_catalog_entries(true)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(NodeAnnouncementBundle {
            signed_manifest,
            platform: cfg.platform,
            mesh_port: self.mesh_port(),
            is_ca_issuer: self.is_ca_issuer(),
            cached_models: self.list_shareable_local_blobs(),
            workspaces: if include_workspaces {
                self.list_local_owned_workspaces()
            } else {
                Vec::new()
            },
            chat_digests: if include_workspaces {
                self.build_local_chat_digests()
            } else {
                Vec::new()
            },
            deleted_goal_ids,
            active_chat_streams: if include_workspaces {
                self.list_local_active_chat_streams()
            } else {
                Vec::new()
            },
            automation_digests: if include_workspaces {
                self.build_local_automation_digests()
            } else {
                Vec::new()
            },
            deleted_automation_ids,
            active_automation_runs: if include_workspaces {
                self.list_local_active_automation_runs()
            } else {
                Vec::new()
            },
            custom_catalog_entries,
            workspace_memory_digests: if include_workspaces {
                self.build_local_workspace_memory_digests()
            } else {
                Vec::new()
            },
            permission_digests: if include_workspaces {
                self.build_local_permission_digests()
            } else {
                Vec::new()
            },
            granted_sync_scope: scope,
            shared_external_providers: self.list_shareable_external_providers(),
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
        shared_external_providers: Option<Vec<SharedExternalProvider>>,
        peer_workspaces: Vec<RegisteredWorkspace>,
        reconcile_workspaces: bool,
        latency_ms: Option<u32>,
        sync_scope_override: Option<PeerSyncScope>,
        remote_sync_scope: Option<PeerSyncScope>,
    ) -> Result<()> {
        let now = Utc::now();
        let manifest = signed_manifest.manifest;
        let effective_scope = sync_scope_override.unwrap_or_else(|| self.peer_sync_scope(peer_id));
        let record = PairedPeerRecord {
            node_id: peer_id.clone(),
            display_name: manifest.display_name.clone(),
            cert_sha256: cert_sha256.to_string(),
            endpoint: Some(endpoint.to_string()),
            last_manifest: Some(manifest.clone()),
            sync_scope: effective_scope,
            last_seen_at: now,
        };
        self.runtime.store().upsert_peer(&record)?;
        if let Some(explicit_scope) = sync_scope_override {
            let _ = self
                .runtime
                .store()
                .set_peer_sync_scope(peer_id, explicit_scope);
        }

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
            let prev = guard.get(peer_id);
            let prev_latency = prev.and_then(|p| p.latency_ms);
            let prev_inbound = prev.and_then(|p| p.last_inbound_at);
            let prev_models = prev.map(|p| p.cached_models.clone()).unwrap_or_default();
            let prev_shared_external_providers = prev
                .map(|p| p.shared_external_providers.clone())
                .unwrap_or_default();
            let prev_completed_at = prev.and_then(|p| p.last_subtask_completed_at);
            let prev_state = prev.map(|p| p.manifest.state);
            let prev_outbound_probe_failing =
                prev.map(|p| p.outbound_probe_failing).unwrap_or(false);
            let prev_remote_sync_scope = prev
                .map(|p| p.remote_sync_scope)
                .unwrap_or(PeerSyncScope::ComputeAndWorkspaces);

            let (effective_state, next_completed_at) =
                reconcile_incoming_peer_state(prev_state, prev_completed_at, manifest.state, now);
            let mut merged_manifest = manifest;
            merged_manifest.state = effective_state;

            guard.insert(
                peer_id.clone(),
                LivePeerEntry {
                    node_id: peer_id.clone(),
                    cert_sha256: cert_sha256.to_string(),
                    endpoint,
                    platform,
                    is_ca_issuer,
                    manifest: merged_manifest,
                    cached_models: if cached_models.is_empty() {
                        prev_models
                    } else {
                        cached_models
                    },
                    shared_external_providers: shared_external_providers
                        .unwrap_or(prev_shared_external_providers),
                    online: true,
                    latency_ms: latency_ms.or(prev_latency),
                    last_seen_at: now,
                    last_inbound_at: prev_inbound,
                    last_subtask_completed_at: next_completed_at,
                    outbound_probe_failing: prev_outbound_probe_failing,
                    remote_sync_scope: remote_sync_scope.unwrap_or(prev_remote_sync_scope),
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

    /// Clears the post-completion stale-`Computing` guard as soon as a new remote subtask stream
    /// opens on `peer_id` so the new turn's real `Computing` announcements are accepted normally.
    pub(crate) fn mark_peer_subtask_started(&self, peer_id: &NodeId) {
        if let Ok(mut guard) = self.live_peers.write() {
            if let Some(entry) = guard.get_mut(peer_id) {
                entry.last_subtask_completed_at = None;
            }
        }
    }

    /// Immediately reconciles a worker peer's cached lifecycle state out of `Computing` when its
    /// SSE stream delivers `Completed`, avoiding the race where the next tool turn or queued
    /// subtask runs `<1ms` later and spuriously bounces off the worker before peer-sync refreshes.
    pub(crate) fn mark_peer_subtask_completed(
        &self,
        peer_id: &NodeId,
        model_id: &str,
        tok_per_sec: f32,
    ) {
        if let Ok(mut guard) = self.live_peers.write() {
            if let Some(entry) = guard.get_mut(peer_id) {
                let now = Utc::now();
                let model_changed = !model_id.is_empty()
                    && entry
                        .manifest
                        .compute
                        .loaded_model
                        .as_deref()
                        .is_some_and(|prev| prev != model_id);
                if !model_id.is_empty()
                    && (entry.manifest.compute.loaded_model.is_none() || model_changed)
                {
                    entry.manifest.compute.loaded_model = Some(model_id.to_string());
                }
                if tok_per_sec.is_finite() && tok_per_sec > 0.0 {
                    let previous = if model_changed {
                        None
                    } else {
                        Some(entry.manifest.compute.bench_tok_per_sec)
                    };
                    entry.manifest.compute.bench_tok_per_sec =
                        smooth_tok_per_sec(previous, tok_per_sec);
                }
                if entry.manifest.state == NodeLifecycleState::Computing {
                    entry.manifest.state = if entry.manifest.compute.loaded_model.is_some() {
                        NodeLifecycleState::ModelWarm
                    } else {
                        NodeLifecycleState::IdleEligible
                    };
                }
                entry.last_seen_at = now;
                entry.last_subtask_completed_at = Some(now);
            }
        }
    }

    /// Immediately marks a worker peer as `ActiveUser` when its SSE stream delivers `Yielded` so
    /// subsequent dispatches fail over cleanly without re-selecting a just-preempted worker.
    pub(crate) fn mark_peer_subtask_yielded(&self, peer_id: &NodeId) {
        if let Ok(mut guard) = self.live_peers.write() {
            if let Some(entry) = guard.get_mut(peer_id) {
                entry.manifest.state = NodeLifecycleState::ActiveUser;
                entry.last_seen_at = Utc::now();
                entry.last_subtask_completed_at = None;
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
            sync_scope: self.peer_sync_scope(peer_id),
            last_seen_at: now,
        };
        self.runtime.store().upsert_peer(&record)?;

        if let Ok(mut guard) = self.live_peers.write() {
            if let Some(entry) = guard.get_mut(peer_id) {
                let (effective_state, next_completed_at) = reconcile_incoming_peer_state(
                    Some(entry.manifest.state),
                    entry.last_subtask_completed_at,
                    manifest.state,
                    now,
                );
                let mut merged_manifest = manifest;
                merged_manifest.state = effective_state;
                entry.manifest = merged_manifest;
                entry.online = true;
                entry.last_seen_at = now;
                entry.last_inbound_at = Some(now);
                entry.last_subtask_completed_at = next_completed_at;
            }
        }
        Ok(())
    }
}

/// Grace window during which an in-flight peer-sync poll reporting `Computing` will not regress a
/// peer that just completed a subtask on our own SSE stream back to `Computing`.
const STALE_COMPUTING_REGRESSION_GRACE_MS: i64 = 2_500;

fn reconcile_incoming_peer_state(
    prev_state: Option<NodeLifecycleState>,
    prev_completed_at: Option<DateTime<Utc>>,
    incoming_state: NodeLifecycleState,
    now: DateTime<Utc>,
) -> (NodeLifecycleState, Option<DateTime<Utc>>) {
    if incoming_state == NodeLifecycleState::Computing {
        if let (Some(prev), Some(completed_at)) = (prev_state, prev_completed_at) {
            let age_ms = now.signed_duration_since(completed_at).num_milliseconds();
            if prev.is_available_for_work()
                && (0..=STALE_COMPUTING_REGRESSION_GRACE_MS).contains(&age_ms)
            {
                return (prev, Some(completed_at));
            }
        }
        return (incoming_state, None);
    }
    (incoming_state, None)
}

impl MeshManager {
    pub(crate) async fn broadcast_yield_event(&self, event: &YieldEvent) {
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
        self.generate_pairing_ticket_with_scope(PeerSyncScope::ComputeAndWorkspaces)
            .await
    }

    /// Generates a 2-minute QR + 6-digit PIN pairing ticket with the specified initial
    /// `PeerSyncScope` for the joining peer.
    pub async fn generate_pairing_ticket_with_scope(
        &self,
        sync_scope: PeerSyncScope,
    ) -> Result<PairingTicketWithQr> {
        if self.inner.is_ca_issuer() {
            return self.inner.create_local_ca_pairing_ticket(sync_scope);
        }

        let ca_peer = {
            let guard = self
                .inner
                .live_peers
                .read()
                .map_err(|_| SymphonyError::Pairing("peer table lock poisoned".into()))?;
            guard
                .values()
                .find(|p| p.online && p.is_ca_issuer && p.remote_sync_scope.allows_workspaces())
                .cloned()
        };

        if let Some(peer) = ca_peer {
            let identity = self.inner.current_identity()?;
            let (client, base_url) =
                build_mtls_http_client(&identity, Some(&peer.node_id), peer.endpoint)?;
            let resp = client
                .post(format!("{base_url}/mesh/v1/pair/delegate-ticket"))
                .json(&DelegateTicketRequest { sync_scope })
                .send()
                .await
                .map_err(|e| SymphonyError::Network(format_reqwest_error(&e)))?;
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
        let joiner_sync_scope = req.sync_scope();
        let local_bundle = self
            .inner
            .build_local_announcement_for_scope(joiner_sync_scope)
            .await?;

        let (target_addr, expected_fp, auth) = match req {
            JoinMeshRequest::QrUri { qr_uri, .. } => {
                let ticket = PairingTicket::from_qr_uri(&qr_uri)?;
                if ticket.is_expired(Utc::now()) {
                    return Err(SymphonyError::Pairing(
                        "QR pairing ticket has expired".into(),
                    ));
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
                ..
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
            joiner_sync_scope,
        };

        let http_resp = pairing_client
            .post(format!("{base_url}/mesh/v1/pair/join"))
            .json(&join_payload)
            .send()
            .await
            .map_err(|e| {
                SymphonyError::Pairing(format!(
                    "pairing TLS connection to {target_addr} failed: {}",
                    format_reqwest_error(&e)
                ))
            })?;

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
        let issuer_endpoint_str = issuer_endpoint.to_string();
        let _ = self.inner.runtime.update_node_config(|cfg| {
            if !cfg.static_peers.contains(&issuer_endpoint_str) {
                cfg.static_peers.push(issuer_endpoint_str.clone());
            }
        });

        let issuer_ca_hash = sha256_hex(joined.issued_identity.ca_cert_pem.as_bytes());
        let accepted_issuer_workspaces = if joiner_sync_scope.allows_workspaces() {
            joined.issuer_workspaces
        } else {
            Vec::new()
        };
        self.inner.record_authenticated_peer(
            &issuer_id,
            &issuer_ca_hash,
            issuer_endpoint,
            joined.issuer_manifest,
            joined.issuer_platform,
            true,
            Vec::new(),
            None,
            accepted_issuer_workspaces,
            !joiner_sync_scope.allows_workspaces(),
            None,
            Some(joiner_sync_scope),
            Some(joined.issuer_sync_scope),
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
        let full_announcement = self
            .inner
            .build_local_announcement_for_scope(PeerSyncScope::ComputeAndWorkspaces)
            .await?;
        let compute_only_announcement = self
            .inner
            .build_local_announcement_for_scope(PeerSyncScope::ComputeOnly)
            .await?;
        let self_bound = self.bound_addr();

        let mut targets: Vec<(Option<NodeId>, SocketAddr)> = Vec::new();
        let mut seen_addrs: BTreeSet<SocketAddr> = BTreeSet::new();
        let mut endpoint_to_scope: BTreeMap<SocketAddr, PeerSyncScope> = BTreeMap::new();
        let mut peer_scopes: BTreeMap<NodeId, PeerSyncScope> = BTreeMap::new();

        if let Ok(saved_peers) = self.inner.runtime.store().list_peers() {
            for p in &saved_peers {
                peer_scopes.insert(p.node_id.clone(), p.sync_scope);
                if let Some(ep_str) = p.endpoint.as_deref() {
                    if let Ok(sock) = ep_str.parse::<SocketAddr>() {
                        endpoint_to_scope.insert(sock, p.sync_scope);
                        if sock.port() != DEFAULT_MESH_PORT {
                            endpoint_to_scope.insert(
                                SocketAddr::new(sock.ip(), DEFAULT_MESH_PORT),
                                p.sync_scope,
                            );
                        }
                    }
                }
            }
        }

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

        let local_lan_ip = detect_primary_lan_ip();
        let probe_targets: Vec<(Option<NodeId>, SocketAddr)> = targets
            .into_iter()
            .filter(|(_, addr)| {
                !(addr.port() == self_bound.port()
                    && (addr.ip() == self_bound.ip()
                        || addr.ip().is_loopback() && self_bound.ip().is_unspecified()
                        || addr.ip() == local_lan_ip))
            })
            .collect();

        let probe_results = stream::iter(probe_targets)
            .map(|(known_id, addr)| {
                let local_identity = &local_identity;
                let scope = known_id
                    .as_ref()
                    .and_then(|pid| peer_scopes.get(pid).copied())
                    .or_else(|| endpoint_to_scope.get(&addr).copied())
                    .unwrap_or(PeerSyncScope::ComputeAndWorkspaces);
                let local_announcement = if scope.allows_workspaces() {
                    &full_announcement
                } else {
                    &compute_only_announcement
                };
                async move {
                    let res = self
                        .probe_single_peer(
                            local_identity,
                            known_id.as_ref(),
                            addr,
                            local_announcement,
                        )
                        .await;
                    (known_id, addr, res)
                }
            })
            .buffer_unordered(8)
            .collect::<Vec<_>>()
            .await;

        let mut succeeded_peers: BTreeSet<NodeId> = BTreeSet::new();
        let mut failed_peers: BTreeMap<NodeId, (SocketAddr, String)> = BTreeMap::new();

        for (known_id, addr, probe_res) in probe_results {
            match probe_res {
                Ok(remote_id) => {
                    succeeded_peers.insert(remote_id);
                }
                Err(err) => {
                    debug!(peer_addr = %addr, error = %err, "mTLS peer sync probe unreachable");
                    if let Some(pid) = known_id {
                        failed_peers.entry(pid).or_insert((addr, err.to_string()));
                    }
                }
            }
        }

        const INBOUND_ALIVE_GRACE_SECS: i64 = 12;
        let now = Utc::now();
        let mut went_offline: Vec<NodeId> = Vec::new();
        if let Ok(mut guard) = self.inner.live_peers.write() {
            for pid in &succeeded_peers {
                if let Some(entry) = guard.get_mut(pid) {
                    entry.outbound_probe_failing = false;
                }
            }
            for (pid, (failed_addr, err_msg)) in failed_peers {
                if !succeeded_peers.contains(&pid) {
                    if let Some(entry) = guard.get_mut(&pid) {
                        let recently_announced_inbound = entry.last_inbound_at.is_some_and(|ts| {
                            now.signed_duration_since(ts).num_seconds() < INBOUND_ALIVE_GRACE_SECS
                        });
                        if entry.online {
                            if !entry.outbound_probe_failing || !recently_announced_inbound {
                                warn!(
                                    peer_id = %pid,
                                    peer_addr = %failed_addr,
                                    inbound_alive = recently_announced_inbound,
                                    error = %err_msg,
                                    "outbound mTLS probe to online peer failed"
                                );
                                entry.outbound_probe_failing = true;
                            } else {
                                debug!(
                                    peer_id = %pid,
                                    peer_addr = %failed_addr,
                                    inbound_alive = true,
                                    error = %err_msg,
                                    "outbound mTLS probe to inbound-alive peer still failing"
                                );
                            }
                        }
                        if !recently_announced_inbound {
                            if entry.online {
                                went_offline.push(pid.clone());
                            }
                            entry.online = false;
                            entry.outbound_probe_failing = false;
                        }
                    }
                }
            }
        }
        for offline_peer in went_offline {
            self.inner
                .reconcile_peer_live_streams(&offline_peer, Vec::new());
            self.inner
                .reconcile_peer_active_automation_runs(&offline_peer, Vec::new());
        }

        Ok(())
    }

    pub(crate) async fn probe_single_peer(
        &self,
        local_identity: &NodeIdentity,
        known_id: Option<&NodeId>,
        addr: SocketAddr,
        local_announcement: &NodeAnnouncementBundle,
    ) -> Result<NodeId> {
        let (client, base_url) = build_mtls_http_client(local_identity, known_id, addr)?;
        let resp = client
            .post(format!("{base_url}/mesh/v1/announce"))
            .timeout(Duration::from_secs(6))
            .json(local_announcement)
            .send()
            .await
            .map_err(|e| SymphonyError::Network(format_reqwest_error(&e)))?;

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

        let local_scope = self.inner.peer_sync_scope(&remote_id);
        let remote_scope = remote_bundle.granted_sync_scope;
        let allow_workspace_sync =
            local_scope.allows_workspaces() && remote_scope.allows_workspaces();

        let remote_endpoint = SocketAddr::new(addr.ip(), remote_bundle.mesh_port);
        let remote_digests = remote_bundle.chat_digests;
        let remote_deleted = remote_bundle.deleted_goal_ids;
        let remote_live_streams = remote_bundle.active_chat_streams;
        let remote_auto_digests = remote_bundle.automation_digests;
        let remote_deleted_autos = remote_bundle.deleted_automation_ids;
        let remote_active_autos = remote_bundle.active_automation_runs;
        let remote_custom_catalog = remote_bundle.custom_catalog_entries;
        let remote_memory_digests = remote_bundle.workspace_memory_digests;
        let remote_permission_digests = remote_bundle.permission_digests;
        if allow_workspace_sync && !remote_custom_catalog.is_empty() {
            let _ = self
                .inner
                .runtime
                .store()
                .merge_remote_custom_catalog_entries(&remote_custom_catalog);
        }

        let accepted_workspaces = if allow_workspace_sync {
            remote_bundle.workspaces
        } else {
            Vec::new()
        };

        self.inner.record_authenticated_peer(
            &remote_id,
            &existing_cert_hash,
            remote_endpoint,
            remote_bundle.signed_manifest,
            remote_bundle.platform,
            remote_bundle.is_ca_issuer,
            remote_bundle.cached_models,
            Some(remote_bundle.shared_external_providers),
            accepted_workspaces,
            true,
            rtt_ms,
            None,
            Some(remote_scope),
        )?;

        self.inner.reconcile_peer_live_streams(
            &remote_id,
            if allow_workspace_sync {
                remote_live_streams
            } else {
                Vec::new()
            },
        );
        self.inner.reconcile_peer_active_automation_runs(
            &remote_id,
            if allow_workspace_sync {
                remote_active_autos
            } else {
                Vec::new()
            },
        );

        if allow_workspace_sync {
            self.inner
                .reconcile_peer_chats(
                    remote_id.clone(),
                    remote_endpoint,
                    remote_digests,
                    remote_deleted,
                )
                .await;

            self.inner
                .reconcile_peer_automations(
                    remote_id.clone(),
                    remote_endpoint,
                    remote_auto_digests,
                    remote_deleted_autos,
                )
                .await;

            self.inner
                .reconcile_peer_workspace_memories(
                    remote_id.clone(),
                    remote_endpoint,
                    remote_memory_digests,
                )
                .await;

            self.inner
                .reconcile_peer_permissions(
                    remote_id.clone(),
                    remote_endpoint,
                    remote_permission_digests,
                )
                .await;
        }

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
            peer_profile: None,
        }];

        for sp in saved_peers {
            if sp.node_id == cfg.node_id {
                continue;
            }
            paired_ids.insert(sp.node_id.clone());
            if let Some(live) = live_map.get(&sp.node_id) {
                if live.online
                    && sp.sync_scope.allows_workspaces()
                    && live.remote_sync_scope.allows_workspaces()
                {
                    election_candidates.push(ElectionCandidate {
                        manifest: live.manifest.clone(),
                        platform: live.platform,
                        has_cached_models: !live.cached_models.is_empty(),
                        peer_profile: None,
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
                    shared_external_providers: if live.online {
                        live.shared_external_providers.clone()
                    } else {
                        Vec::new()
                    },
                    sync_scope: sp.sync_scope,
                    remote_sync_scope: live.remote_sync_scope,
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
                    shared_external_providers: Vec::new(),
                    sync_scope: sp.sync_scope,
                    remote_sync_scope: PeerSyncScope::ComputeAndWorkspaces,
                    last_seen_at: sp.last_seen_at,
                });
            }
        }

        // Also include any live same-mesh peers discovered via mDNS that haven't been listed yet.
        for (pid, live) in &live_map {
            if *pid != cfg.node_id && !paired_ids.contains(pid) {
                paired_ids.insert(pid.clone());
                let local_scope = self.inner.peer_sync_scope(pid);
                if live.online
                    && local_scope.allows_workspaces()
                    && live.remote_sync_scope.allows_workspaces()
                {
                    election_candidates.push(ElectionCandidate {
                        manifest: live.manifest.clone(),
                        platform: live.platform,
                        has_cached_models: !live.cached_models.is_empty(),
                        peer_profile: None,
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
                    shared_external_providers: if live.online {
                        live.shared_external_providers.clone()
                    } else {
                        Vec::new()
                    },
                    sync_scope: local_scope,
                    remote_sync_scope: live.remote_sync_scope,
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

    pub async fn set_peer_sync_scope(
        &self,
        node_id_raw: &str,
        sync_scope: PeerSyncScope,
    ) -> Result<PairedPeerStatusView> {
        let node_id = NodeId::new(node_id_raw)?;
        let updated = self
            .inner
            .runtime
            .store()
            .set_peer_sync_scope(&node_id, sync_scope)?;
        if !updated {
            return Err(SymphonyError::NotFound(format!(
                "paired peer '{}' not found",
                node_id
            )));
        }

        if !sync_scope.allows_workspaces() {
            if let Err(err) = self
                .inner
                .runtime
                .store()
                .prune_peer_workspaces(&node_id, &[])
            {
                warn!(
                    peer_id = %node_id,
                    error = %err,
                    "failed pruning workspaces after downgrading peer to compute_only"
                );
            }
            self.inner.reconcile_peer_live_streams(&node_id, Vec::new());
            self.inner
                .reconcile_peer_active_automation_runs(&node_id, Vec::new());
        }

        let _ = self.sync_peers_now().await;
        let overview = self.fleet_overview().await?;
        overview
            .paired_peers
            .into_iter()
            .find(|p| p.node_id == node_id.as_str())
            .ok_or_else(|| {
                SymphonyError::NotFound(format!("paired peer '{}' missing after update", node_id))
            })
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

    pub fn set_automation_delegate(&self, delegate: Arc<dyn AutomationSyncDelegate>) {
        let _ = self.inner.automation_delegate.set(delegate);
    }

    pub fn remote_active_automation_runs(&self) -> Vec<ActiveAutomationRunSnapshot> {
        self.inner
            .remote_active_automation_runs
            .read()
            .map(|g| g.values().flatten().cloned().collect())
            .unwrap_or_default()
    }

    pub fn peer_display_name(&self, node_id_raw: &str) -> Option<String> {
        let node_id = NodeId::new(node_id_raw).ok()?;
        if let Ok(guard) = self.inner.live_peers.read() {
            if let Some(entry) = guard.get(&node_id) {
                return Some(entry.manifest.display_name.clone());
            }
        }
        self.inner
            .runtime
            .store()
            .get_peer(&node_id)
            .ok()
            .flatten()
            .map(|p| p.display_name)
    }

    pub async fn broadcast_automation_bundle(&self, automation_id: Uuid) {
        self.inner.broadcast_automation_bundle(automation_id).await;
    }

    pub async fn broadcast_automation_deleted(&self, automation_id: Uuid) {
        self.inner.broadcast_automation_deleted(automation_id).await;
    }

    pub async fn broadcast_active_automation_runs(&self) {
        self.inner.broadcast_active_automation_runs().await;
    }

    pub async fn broadcast_workspace_memories(&self, workspace_id: Uuid) {
        self.inner.broadcast_workspace_memories(workspace_id).await;
    }

    pub async fn broadcast_permissions(&self, workspace_id: Option<Uuid>) {
        self.inner.broadcast_permissions(workspace_id).await;
    }

    /// Broadcasts deterministic notification keys to paired `ComputeAndWorkspaces` peers so they
    /// immediately withdraw matching OS notifications after user interaction on this device.
    pub async fn broadcast_notification_dismiss(&self, keys: Vec<String>) {
        self.inner.broadcast_notification_dismiss(keys).await;
    }

    fn resolve_online_peer_endpoint(&self, owner_node_id: &str) -> Result<(NodeId, SocketAddr)> {
        let node_id = NodeId::new(owner_node_id)?;
        let display = self
            .peer_display_name(owner_node_id)
            .unwrap_or_else(|| owner_node_id.to_string());
        let entry = self
            .inner
            .live_peers
            .read()
            .ok()
            .and_then(|g| g.get(&node_id).cloned());
        match entry {
            Some(peer) if peer.online => Ok((peer.node_id, peer.endpoint)),
            _ => Err(SymphonyError::Network(format!(
                "Owner device '{display}' is offline"
            ))),
        }
    }

    /// Triggers an immediate manual run of `automation_id` on its owning mesh peer.
    pub async fn remote_trigger_automation(
        &self,
        owner_node_id: &str,
        automation_id: Uuid,
    ) -> Result<AutomationRun> {
        let (peer_id, endpoint) = self.resolve_online_peer_endpoint(owner_node_id)?;
        let display = self
            .peer_display_name(owner_node_id)
            .unwrap_or_else(|| owner_node_id.to_string());
        let identity = self.inner.current_identity()?;
        let (client, base_url) = build_mtls_http_client(&identity, Some(&peer_id), endpoint)?;

        // Push our latest local bundle first so any recent offline edits reach the owner before running.
        if let Ok(Some(bundle)) = self
            .inner
            .runtime
            .store()
            .get_automation_bundle(automation_id)
        {
            let _ = client
                .post(format!("{base_url}/mesh/v1/automations/sync-bundle"))
                .timeout(Duration::from_secs(4))
                .json(&bundle)
                .send()
                .await;
        }

        let resp = client
            .post(format!(
                "{base_url}/mesh/v1/automations/{automation_id}/run"
            ))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| {
                SymphonyError::Network(format!(
                    "Owner device '{display}' is offline or unreachable ({})",
                    format_reqwest_error(&e)
                ))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_text = resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                .unwrap_or_else(|| format!("owner node returned HTTP {}", status.as_u16()));
            return Err(if status == reqwest::StatusCode::BAD_REQUEST {
                SymphonyError::Validation(err_text)
            } else if status == reqwest::StatusCode::NOT_FOUND {
                SymphonyError::NotFound(err_text)
            } else {
                SymphonyError::Network(err_text)
            });
        }

        resp.json::<AutomationRun>()
            .await
            .map_err(|e| SymphonyError::Network(format!("invalid remote automation run: {e}")))
    }

    /// Cancels an active run of `automation_id` on its owning mesh peer.
    pub async fn remote_cancel_automation(
        &self,
        owner_node_id: &str,
        automation_id: Uuid,
    ) -> Result<bool> {
        let (peer_id, endpoint) = self.resolve_online_peer_endpoint(owner_node_id)?;
        let display = self
            .peer_display_name(owner_node_id)
            .unwrap_or_else(|| owner_node_id.to_string());
        let identity = self.inner.current_identity()?;
        let (client, base_url) = build_mtls_http_client(&identity, Some(&peer_id), endpoint)?;

        let resp = client
            .post(format!(
                "{base_url}/mesh/v1/automations/{automation_id}/cancel"
            ))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| {
                SymphonyError::Network(format!(
                    "Owner device '{display}' is offline or unreachable ({})",
                    format_reqwest_error(&e)
                ))
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let err_text = resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                .unwrap_or_else(|| format!("owner node returned HTTP {}", status.as_u16()));
            return Err(SymphonyError::Network(err_text));
        }

        let body = resp
            .json::<RemoteAutomationCancelResponse>()
            .await
            .map_err(|e| {
                SymphonyError::Network(format!("invalid remote automation cancel response: {e}"))
            })?;
        Ok(body.cancelled)
    }
}

pub(crate) fn push_coalesced_live_event(
    pending: &mut Vec<MeshLiveChatEvent>,
    evt: MeshLiveChatEvent,
) {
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

/// Per-peer sequential dispatcher for outbound `/mesh/v1/chat/live-events` batches.
///
/// Each online peer gets its own FIFO worker so:
/// 1. Lifecycle events (`TurnStarted -> Delta/Tool -> TurnFinished`) can never overtake each other
///    on the wire and resurrect a stopped turn.
/// 2. One slow or unreachable peer never blocks live delivery to healthy peers.
pub(crate) struct LiveEventFanoutDispatcher {
    peer_queues:
        BTreeMap<NodeId, tokio::sync::mpsc::UnboundedSender<(SocketAddr, Vec<MeshLiveChatEvent>)>>,
}

impl LiveEventFanoutDispatcher {
    pub(crate) fn new() -> Self {
        Self {
            peer_queues: BTreeMap::new(),
        }
    }

    pub(crate) fn dispatch(&mut self, inner: &Arc<MeshInner>, events: Vec<MeshLiveChatEvent>) {
        if events.is_empty() {
            return;
        }
        let peers = inner.online_workspace_sync_peers();

        if peers.is_empty() {
            return;
        }

        let online_ids: BTreeSet<NodeId> = peers.iter().map(|(pid, _)| pid.clone()).collect();
        self.peer_queues
            .retain(|pid, tx| online_ids.contains(pid) && !tx.is_closed());

        for (pid, addr) in peers {
            let tx = self.peer_queues.entry(pid.clone()).or_insert_with(|| {
                let (peer_tx, mut peer_rx) =
                    tokio::sync::mpsc::unbounded_channel::<(SocketAddr, Vec<MeshLiveChatEvent>)>();
                let worker_inner = inner.clone();
                let worker_pid = pid.clone();
                let stop = inner.shutdown.clone();
                tokio::spawn(async move {
                    loop {
                        let first = tokio::select! {
                            _ = stop.cancelled() => break,
                            msg = peer_rx.recv() => msg,
                        };
                        let Some((mut target_addr, mut merged_events)) = first else {
                            break;
                        };
                        // Drain any queued batches while coalescing consecutive deltas in FIFO order.
                        while let Ok((next_addr, next_events)) = peer_rx.try_recv() {
                            target_addr = next_addr;
                            for evt in next_events {
                                push_coalesced_live_event(&mut merged_events, evt);
                            }
                        }
                        let Ok(identity) = worker_inner.current_identity() else {
                            continue;
                        };
                        if let Ok((client, base_url)) =
                            build_mtls_http_client(&identity, Some(&worker_pid), target_addr)
                        {
                            let batch = RemoteLiveChatEventsBatch {
                                events: merged_events,
                                bundles: Vec::new(),
                            };
                            let _ = client
                                .post(format!("{base_url}/mesh/v1/chat/live-events"))
                                .timeout(Duration::from_secs(3))
                                .json(&batch)
                                .send()
                                .await;
                        }
                    }
                });
                peer_tx
            });
            let _ = tx.send((addr, events.clone()));
        }
    }
}

pub(crate) async fn resolve_endpoint_addr(raw: &str) -> Result<SocketAddr> {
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
