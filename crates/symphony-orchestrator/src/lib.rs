//! `symphony-orchestrator` — Conductor election, interactive agent loop,
//! and idle worker ranking.

pub mod agent_loop;
pub mod engine;

use symphony_core::domain::{
    CapabilityManifest, ConductorScore, ConductorWeights, ModelTier, NodeCapability, NodeId,
    NodeLifecycleState, PlatformTarget, ThermalStatus,
};

pub use agent_loop::{
    run_agent_loop, strip_think_blocks, AgentLlmPort, AgentLoopConfig, AgentLoopContext,
    AgentLoopEvent, AgentLoopResult, ApprovalWaiterPort, MeshDeviceStatus, MeshStatusPort,
    MeshStatusReport, SessionContextSkill, SessionContextSnapshot, SessionContextTool,
    SubagentLoopOptions, SubagentRunnerPort, SubagentSpawnRequest, SESSION_CONTEXT_TOOL_NAME,
};
pub use engine::{
    BoxFuture, InferenceMeshPort, LocalWorkspaceExecPort, OrchestratorEngine, WorkspaceExecPort,
};

/// Candidate peer input for deterministic Conductor election and worker ranking across the LAN mesh.
#[derive(Debug, Clone)]
pub struct ElectionCandidate {
    pub manifest: CapabilityManifest,
    pub platform: PlatformTarget,
    /// True when the peer advertises at least one locally installed GGUF model blob (`cached_models`)
    /// that can be loaded on demand even if `manifest.compute.loaded_model` is currently `None`.
    pub has_cached_models: bool,
}

impl ElectionCandidate {
    pub fn new(manifest: CapabilityManifest, platform: PlatformTarget) -> Self {
        Self {
            manifest,
            platform,
            has_cached_models: false,
        }
    }

    pub fn with_cached_models(mut self, has_cached_models: bool) -> Self {
        self.has_cached_models = has_cached_models;
        self
    }
}

/// Elects the highest-scoring online node as the active Symphony Conductor (`PLAN.md` §6.1).
/// Ties are broken deterministically by lexicographical `NodeId` order so every peer converges.
pub fn elect_conductor(
    candidates: &[ElectionCandidate],
    weights: &ConductorWeights,
) -> Option<ConductorScore> {
    let mut scored: Vec<ConductorScore> = candidates
        .iter()
        .filter_map(|c| ConductorScore::evaluate(&c.manifest, c.platform, weights))
        .collect();

    scored.sort_by(|a, b| {
        b.total_score
            .total_cmp(&a.total_score)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    scored.into_iter().next()
}

/// Ranks eligible idle worker nodes (`IDLE_ELIGIBLE` or `MODEL_WARM`) for preemptible inference,
/// preferring dedicated idle workers with already-warm models (`MODEL_WARM`) and excluding nodes
/// that recently yielded (`excluded_nodes`).
pub fn rank_idle_workers(
    candidates: &[ElectionCandidate],
    excluded_nodes: &[NodeId],
) -> Vec<NodeId> {
    let mut eligible: Vec<(&ElectionCandidate, f64)> = candidates
        .iter()
        .filter(|c| {
            let m = &c.manifest;
            let has_model_or_cache = m.compute.loaded_model.is_some() || c.has_cached_models;
            !excluded_nodes.contains(&m.node_id)
                && m.compute.share_enabled
                && m.has_capability(NodeCapability::Inference)
                && has_model_or_cache
                && m.state.is_available_for_work()
                && !matches!(
                    m.power.thermal,
                    ThermalStatus::Serious | ThermalStatus::Critical
                )
        })
        .map(|c| {
            let warm_bonus = if c.manifest.state == NodeLifecycleState::ModelWarm
                && c.manifest.compute.loaded_model.is_some()
            {
                25.0
            } else if c.manifest.compute.loaded_model.is_some() {
                4.0
            } else {
                0.0
            };
            let tier = ModelTier::from_param_billions(c.manifest.compute.param_billions);
            let tier_score = match tier {
                ModelTier::Medium => 24.0,
                ModelTier::Large => 20.0,
                ModelTier::Small => 8.0,
            };
            let worker_affinity = match c.platform {
                PlatformTarget::LinuxX86_64 => 16.0,
                PlatformTarget::Macos => 14.0,
                PlatformTarget::LinuxArm64 => 10.0,
                PlatformTarget::Android => 4.0,
            };
            let tps_score = (c.manifest.compute.bench_tok_per_sec as f64).clamp(1.0, 80.0) * 0.5;
            let mut health_penalty = 0.0;
            if c.manifest.power.thermal == ThermalStatus::Fair {
                health_penalty += 8.0;
            }
            if let Some(bat_c) = c.manifest.power.battery_temp_c {
                if bat_c >= 38.0 {
                    health_penalty += ((bat_c - 37.0) as f64).min(6.0) * 3.0;
                }
            }
            if let Some(si_c) = c.manifest.power.peak_silicon_temp_c() {
                if si_c >= 80.0 {
                    health_penalty += ((si_c - 79.0) as f64).min(10.0) * 1.5;
                }
            }
            (
                c,
                warm_bonus + tier_score + worker_affinity + tps_score - health_penalty,
            )
        })
        .collect();

    eligible.sort_by(|(ca, sa), (cb, sb)| {
        sb.total_cmp(sa)
            .then_with(|| ca.manifest.node_id.cmp(&cb.manifest.node_id))
    });

    eligible
        .into_iter()
        .map(|(c, _)| c.manifest.node_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use symphony_core::domain::{
        CapabilityManifest, ComputeTelemetry, CpuArch, NodeCapability, NodeId, NodeLifecycleState,
        OsFamily, PowerTelemetry, ThermalStatus,
    };
    use symphony_core::{Result, SymphonyStore};

    use super::*;

    fn make_manifest(
        id: &str,
        name: &str,
        params_b: u16,
        state: NodeLifecycleState,
        code_exec: bool,
    ) -> CapabilityManifest {
        let mut caps = vec![NodeCapability::Inference];
        if code_exec {
            caps.push(NodeCapability::CodeExec);
        }
        CapabilityManifest {
            node_id: NodeId::new(id).unwrap(),
            display_name: name.into(),
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            state,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: true,
                loaded_model: Some(format!("qwen3-{params_b}b")),
                param_billions: params_b,
                context_length: 32_768,
                bench_tok_per_sec: 35.0,
                free_mem_mb: 16_384,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: caps,
        }
    }

    #[tokio::test]
    async fn engine_mesh_status_reports_online_available_throttled_and_offline_peers() {
        use symphony_core::store::PairedPeerRecord;

        struct StatusMeshPort {
            local_id: NodeId,
            candidates: Vec<ElectionCandidate>,
        }

        impl InferenceMeshPort for StatusMeshPort {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "Mac Conductor".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let c = self.candidates.clone();
                Box::pin(async move { Ok(c) })
            }
        }

        let store = SymphonyStore::open_in_memory().unwrap();
        let local_id = NodeId::new("node_conductor").unwrap();
        let online_id = NodeId::new("node_linux_gpu").unwrap();
        let hot_id = NodeId::new("node_hot_phone").unwrap();
        let offline_id = NodeId::new("node_offline_tablet").unwrap();

        store
            .upsert_peer(&PairedPeerRecord {
                node_id: offline_id.clone(),
                display_name: "Offline Tablet".into(),
                cert_sha256: "sha-offline".into(),
                endpoint: Some("192.168.1.50:41777".into()),
                last_manifest: None,
                sync_scope: symphony_core::domain::PeerSyncScope::ComputeAndWorkspaces,
                last_seen_at: chrono::Utc::now(),
            })
            .unwrap();

        let online_manifest = make_manifest(
            online_id.as_str(),
            "Linux GPU",
            32,
            NodeLifecycleState::ModelWarm,
            true,
        );
        let mut hot_manifest = make_manifest(
            hot_id.as_str(),
            "Hot Phone",
            3,
            NodeLifecycleState::IdleEligible,
            true,
        );
        hot_manifest.power.thermal = ThermalStatus::Serious;

        let mesh = Arc::new(StatusMeshPort {
            local_id: local_id.clone(),
            candidates: vec![
                ElectionCandidate::new(online_manifest, PlatformTarget::LinuxX86_64)
                    .with_cached_models(true),
                ElectionCandidate::new(hot_manifest, PlatformTarget::Android)
                    .with_cached_models(true),
            ],
        });
        let engine = OrchestratorEngine::new(store, mesh);

        let report = engine.mesh_status().await.unwrap();
        assert_eq!(report.local_node_id, "node_conductor");
        assert_eq!(report.local_display_name, "Mac Conductor");
        assert_eq!(report.devices.len(), 3);

        let gpu = report
            .devices
            .iter()
            .find(|d| d.node_id == "node_linux_gpu")
            .unwrap();
        assert!(gpu.online);
        assert!(gpu.available_for_work);

        let hot = report
            .devices
            .iter()
            .find(|d| d.node_id == "node_hot_phone")
            .unwrap();
        assert!(hot.online);
        assert!(!hot.available_for_work);

        let offline = report
            .devices
            .iter()
            .find(|d| d.node_id == "node_offline_tablet")
            .unwrap();
        assert!(!offline.online);
        assert!(!offline.available_for_work);
        assert_eq!(offline.display_name, "Offline Tablet");
    }
}
