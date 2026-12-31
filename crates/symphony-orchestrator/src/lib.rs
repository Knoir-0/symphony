//! `symphony-orchestrator` — Conductor election, interactive agent loop,
//! subagent delegation, worker scheduling, and preemption handoff.

pub mod agent_loop;
pub mod engine;

use std::collections::HashMap;

use symphony_core::domain::{
    CapabilityManifest, ConductorScore, ConductorWeights, ModelTier, NodeCapability, NodeId,
    NodeLifecycleState, PeerModelProfile, PlatformTarget, ThermalStatus,
};

pub use agent_loop::{
    run_agent_loop, strip_think_blocks, strip_think_blocks_visible, AgentLlmPort, AgentLoopConfig,
    AgentLoopContext, AgentLoopEvent, AgentLoopResult, ApprovalWaiterPort, MeshDeviceStatus,
    MeshStatusReport, SessionContextSkill, SessionContextSnapshot, SessionContextTool,
    SubagentAttachedFile, SubagentDelegationPort, SubagentProgressUpdate, SubagentTaskResult,
    SubagentTaskSpec, SESSION_CONTEXT_TOOL_NAME,
};
pub use engine::{
    ActiveDelegationView, BoxFuture, InferenceMeshPort, LocalWorkspaceExecPort, OrchestratorEngine,
    WorkerCompletionPayload, WorkerSubtaskStep, WorkspaceExecPort,
};

/// Candidate peer input for deterministic Conductor election and worker scheduling across the LAN mesh.
#[derive(Debug, Clone)]
pub struct ElectionCandidate {
    pub manifest: CapabilityManifest,
    pub platform: PlatformTarget,
    /// True when the peer advertises at least one locally installed GGUF model blob (`cached_models`)
    /// that can be loaded on demand even if `manifest.compute.loaded_model` is currently `None`.
    pub has_cached_models: bool,
    /// Optional empirical runtime profile observed for `(node_id, loaded_model)` across prior turns.
    pub peer_profile: Option<PeerModelProfile>,
}

impl ElectionCandidate {
    pub fn new(manifest: CapabilityManifest, platform: PlatformTarget) -> Self {
        Self {
            manifest,
            platform,
            has_cached_models: false,
            peer_profile: None,
        }
    }

    pub fn with_cached_models(mut self, has_cached_models: bool) -> Self {
        self.has_cached_models = has_cached_models;
        self
    }

    pub fn with_peer_profile(mut self, peer_profile: Option<PeerModelProfile>) -> Self {
        self.peer_profile = peer_profile;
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

/// Ranks eligible idle worker nodes (`IDLE_ELIGIBLE` or `MODEL_WARM`) for preemptible subtasks,
/// preferring dedicated idle workers with already-warm models (`MODEL_WARM`) and excluding nodes
/// that recently yielded (`excluded_nodes`).
pub fn rank_idle_workers(
    candidates: &[ElectionCandidate],
    excluded_nodes: &[NodeId],
) -> Vec<NodeId> {
    rank_workers_for_subtask(true, candidates, excluded_nodes)
}

/// Subtask-aware worker ranking:
/// - Read-only subtasks (`allow_writes = false`) favor `Small` / `Medium` idle workers (`Android`, `Linux (arm64)`) first;
/// - Write-enabled subtasks (`allow_writes = true`) favor `Medium` / `Large` idle workers (`Linux (x86_64)`, `macOS`).
///
/// Peers with `has_cached_models == true` are also eligible for on-demand model loading even when
/// `loaded_model` is `None`, scored below already-warm peers.
pub fn rank_workers_for_subtask(
    allow_writes: bool,
    candidates: &[ElectionCandidate],
    excluded_nodes: &[NodeId],
) -> Vec<NodeId> {
    let empty_slots = HashMap::new();
    rank_workers_for_subtask_with_load(
        allow_writes,
        candidates,
        excluded_nodes,
        &empty_slots,
        usize::MAX,
        None,
    )
}

/// Subtask-aware worker ranking that also enforces per-worker concurrency caps (`busy_slots` /
/// `max_slots_per_worker`) and applies a sticky-affinity bonus for `preferred_worker` so multi-turn
/// ReAct subtasks reuse KV cache on the same peer.
pub fn rank_workers_for_subtask_with_load(
    allow_writes: bool,
    candidates: &[ElectionCandidate],
    excluded_nodes: &[NodeId],
    busy_slots: &HashMap<NodeId, usize>,
    max_slots_per_worker: usize,
    preferred_worker: Option<&NodeId>,
) -> Vec<NodeId> {
    rank_workers_for_subtask_with_size(
        allow_writes,
        candidates,
        excluded_nodes,
        busy_slots,
        max_slots_per_worker,
        preferred_worker,
        0,
    )
}

/// Job-size-aware variant of [`rank_workers_for_subtask_with_load`]:
/// - Small read-only jobs (`<= 4,096` estimated tokens) favor Small / edge peers so they absorb
///   lightweight exploration without occupying desktop hosts.
/// - Medium/large read-only jobs (`> 4,096` tokens) and write-enabled jobs favor Medium/Large
///   desktop peers over Small/mobile peers to prevent throttling and excessive pagination.
pub fn rank_workers_for_subtask_with_size(
    allow_writes: bool,
    candidates: &[ElectionCandidate],
    excluded_nodes: &[NodeId],
    busy_slots: &HashMap<NodeId, usize>,
    max_slots_per_worker: usize,
    preferred_worker: Option<&NodeId>,
    estimated_job_tokens: usize,
) -> Vec<NodeId> {
    let is_heavy_read = !allow_writes && estimated_job_tokens > 4_096;
    let mut eligible: Vec<(&ElectionCandidate, f64)> = candidates
        .iter()
        .filter(|c| {
            let m = &c.manifest;
            let in_flight = busy_slots.get(&m.node_id).copied().unwrap_or(0);
            let has_model_or_cache = m.compute.loaded_model.is_some() || c.has_cached_models;
            in_flight < max_slots_per_worker
                && !excluded_nodes.contains(&m.node_id)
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
                if !allow_writes {
                    8.0
                } else {
                    25.0
                }
            } else if c.manifest.compute.loaded_model.is_some() {
                // Configured model ready to load on demand (slightly preferred over generic cache)
                4.0
            } else {
                // Cold peer with cached GGUF blob(s) — eligible for on-demand load
                0.0
            };
            let sticky_bonus = if preferred_worker == Some(&c.manifest.node_id) {
                18.0
            } else {
                0.0
            };
            let load_penalty =
                (busy_slots.get(&c.manifest.node_id).copied().unwrap_or(0) as f64) * 30.0;
            let tier = ModelTier::from_param_billions(c.manifest.compute.param_billions);
            let tier_score = match (allow_writes, is_heavy_read, tier) {
                (false, false, ModelTier::Small) => 28.0,
                (false, false, ModelTier::Medium) => 18.0,
                (false, false, ModelTier::Large) => 8.0,
                (false, true, ModelTier::Medium) => 24.0,
                (false, true, ModelTier::Large) => 22.0,
                (false, true, ModelTier::Small) => 6.0,
                (true, _, ModelTier::Medium) => 24.0,
                (true, _, ModelTier::Large) => 20.0,
                (true, _, ModelTier::Small) => 8.0,
            };
            let worker_affinity = if allow_writes || is_heavy_read {
                match c.platform {
                    PlatformTarget::LinuxX86_64 => 16.0,
                    PlatformTarget::Macos => 14.0,
                    PlatformTarget::LinuxArm64 => 10.0,
                    PlatformTarget::Android => 4.0,
                }
            } else {
                match c.platform {
                    PlatformTarget::LinuxArm64 => 18.0,
                    PlatformTarget::Android => 16.0,
                    PlatformTarget::LinuxX86_64 => 14.0,
                    PlatformTarget::Macos => 10.0,
                }
            };
            let tps_score = (c.manifest.compute.bench_tok_per_sec as f64).clamp(1.0, 80.0) * 0.5;
            // Gently steer work away from thermally warm peers (before hard yield limits) and
            // peers with high empirical yield/error/truncation rates on the loaded model.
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
            if let Some(ref prof) = c.peer_profile {
                if prof.total_attempts() >= 2 {
                    health_penalty += (prof.disruption_rate() as f64) * 20.0;
                    health_penalty += (prof.truncation_rate() as f64) * 10.0;
                }
            }
            (
                c,
                warm_bonus + sticky_bonus + tier_score + worker_affinity + tps_score
                    - load_penalty
                    - health_penalty,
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
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use chrono::Utc;
    use symphony_core::domain::{
        CapabilityManifest, ComputeTelemetry, CpuArch, NodeCapability, NodeId, NodeLifecycleState,
        OsFamily, PowerTelemetry, RegisteredWorkspace, ThermalStatus, YieldReason,
    };
    use symphony_core::protocol::YieldEvent;
    use symphony_core::{Result, SymphonyStore};
    use symphony_exec::{
        apply_coder_llm_output, read_confined_files, snapshot_workspace_files, ApplyChangesResult,
        WorkspaceFileContent, WorkspaceSnapshot,
    };
    use uuid::Uuid;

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
                loaded_model: Some(format!("qwen-{params_b}b")),
                param_billions: params_b,
                context_length: 32_768,
                bench_tok_per_sec: 28.0,
                free_mem_mb: 20_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: caps,
        }
    }

    struct LocalTestExecAdapter {
        host_manifest: CapabilityManifest,
    }

    impl WorkspaceExecPort for LocalTestExecAdapter {
        fn snapshot_files(
            &self,
            _workspace: RegisteredWorkspace,
            worktree_path: String,
        ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            Box::pin(async move {
                snapshot_workspace_files(&self.host_manifest, Path::new(&worktree_path), 40, 1500)
            })
        }

        fn read_files(
            &self,
            _workspace: RegisteredWorkspace,
            worktree_path: String,
            paths: Vec<String>,
        ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            Box::pin(async move {
                read_confined_files(
                    &self.host_manifest,
                    Path::new(&worktree_path),
                    &paths,
                    16_384,
                )
            })
        }

        fn apply_coder_output(
            &self,
            _workspace: RegisteredWorkspace,
            worktree_path: String,
            raw_output: String,
        ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            Box::pin(async move {
                apply_coder_llm_output(&self.host_manifest, Path::new(&worktree_path), &raw_output)
            })
        }

        fn execute_tool(
            &self,
            workspace: RegisteredWorkspace,
            worktree_path: String,
            tool_name: String,
            arguments: serde_json::Value,
        ) -> BoxFuture<'_, Result<symphony_exec::ToolExecutionOutput>> {
            Box::pin(async move {
                symphony_exec::execute_exec_tool(
                    &self.host_manifest,
                    Path::new(&workspace.root_path),
                    Path::new(&worktree_path),
                    &tool_name,
                    &arguments,
                )
                .await
            })
        }
    }

    #[test]
    fn role_aware_worker_ranking_prefers_small_for_researcher_and_medium_for_coder() {
        let candidates = vec![
            ElectionCandidate::new(
                make_manifest(
                    "node_android",
                    "Android",
                    3,
                    NodeLifecycleState::ModelWarm,
                    false,
                ),
                PlatformTarget::Android,
            ),
            ElectionCandidate::new(
                make_manifest(
                    "node_linux_x86",
                    "Linux (x86_64)",
                    14,
                    NodeLifecycleState::ModelWarm,
                    false,
                ),
                PlatformTarget::LinuxX86_64,
            ),
        ];

        let res_ranked = rank_workers_for_subtask(false, &candidates, &[]);
        assert_eq!(res_ranked[0].as_str(), "node_android");

        let coder_ranked = rank_workers_for_subtask(true, &candidates, &[]);
        assert_eq!(coder_ranked[0].as_str(), "node_linux_x86");
        // Small Android worker remains eligible for Coder (ranked behind larger desktop nodes,
        // and selected immediately when it is the only idle remote peer).
        assert_eq!(coder_ranked[1].as_str(), "node_android");
        let android_only = vec![candidates[0].clone()];
        let android_coder = rank_workers_for_subtask(true, &android_only, &[]);
        assert_eq!(android_coder, vec![NodeId::new("node_android").unwrap()]);

        // Adding a Linux (arm64) node (7B Q4_K_M) gives top Researcher affinity while keeping 14B Linux (x86_64) #1 for Coder
        let mut with_arm64 = candidates;
        with_arm64.push(ElectionCandidate::new(
            make_manifest(
                "node_linux_arm64",
                "Linux (arm64)",
                7,
                NodeLifecycleState::ModelWarm,
                false,
            ),
            PlatformTarget::LinuxArm64,
        ));
        let res_with_arm64 = rank_workers_for_subtask(false, &with_arm64, &[]);
        assert_eq!(res_with_arm64[0].as_str(), "node_linux_arm64");
        let coder_with_arm64 = rank_workers_for_subtask(true, &with_arm64, &[]);
        assert_eq!(coder_with_arm64[0].as_str(), "node_linux_x86");
        assert_eq!(coder_with_arm64[1].as_str(), "node_linux_arm64");
        assert_eq!(coder_with_arm64[2].as_str(), "node_android");
    }

    #[test]
    fn cold_cached_model_peer_is_eligible_and_sticky_and_slot_cap_work() {
        let mut cold_manifest = make_manifest(
            "node_cold_cached",
            "Cold Cached Worker",
            14,
            NodeLifecycleState::IdleEligible,
            false,
        );
        cold_manifest.compute.loaded_model = None;

        let mut no_model_manifest = make_manifest(
            "node_no_model",
            "Empty Worker",
            0,
            NodeLifecycleState::IdleEligible,
            false,
        );
        no_model_manifest.compute.loaded_model = None;

        let warm_manifest = make_manifest(
            "node_warm",
            "Warm Worker",
            14,
            NodeLifecycleState::ModelWarm,
            false,
        );

        let candidates = vec![
            ElectionCandidate::new(cold_manifest, PlatformTarget::LinuxX86_64)
                .with_cached_models(true),
            ElectionCandidate::new(no_model_manifest, PlatformTarget::LinuxX86_64)
                .with_cached_models(false),
            ElectionCandidate::new(warm_manifest, PlatformTarget::LinuxX86_64),
        ];

        // Warm peer ranks first, cold-with-cache ranks second, empty peer is excluded.
        let ranked = rank_workers_for_subtask(true, &candidates, &[]);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].as_str(), "node_warm");
        assert_eq!(ranked[1].as_str(), "node_cold_cached");

        // When node_warm already has 1 active slot (max_slots = 1), the next parallel subtask
        // automatically spreads to node_cold_cached instead of piling onto node_warm!
        let mut busy = HashMap::new();
        busy.insert(NodeId::new("node_warm").unwrap(), 1);
        let spread = rank_workers_for_subtask_with_load(true, &candidates, &[], &busy, 1, None);
        assert_eq!(spread.len(), 1);
        assert_eq!(spread[0].as_str(), "node_cold_cached");

        // Sticky affinity prefers the previous worker for multi-turn KV-cache reuse when free.
        let mut warm_b = make_manifest(
            "node_warm_b",
            "Warm Worker B",
            14,
            NodeLifecycleState::ModelWarm,
            false,
        );
        warm_b.compute.bench_tok_per_sec = 28.0;
        let two_warm = vec![
            ElectionCandidate::new(
                make_manifest(
                    "node_warm_a",
                    "Warm Worker A",
                    14,
                    NodeLifecycleState::ModelWarm,
                    false,
                ),
                PlatformTarget::LinuxX86_64,
            ),
            ElectionCandidate::new(warm_b, PlatformTarget::LinuxX86_64),
        ];
        let pref = NodeId::new("node_warm_b").unwrap();
        let sticky = rank_workers_for_subtask_with_load(
            true,
            &two_warm,
            &[],
            &HashMap::new(),
            1,
            Some(&pref),
        );
        assert_eq!(sticky[0].as_str(), "node_warm_b");
    }

    #[tokio::test]
    async fn delegate_subtasks_fans_out_across_distinct_workers_without_pileup() {
        use std::sync::Mutex as StdMutex;

        struct SpreadTrackingMesh {
            conductor_id: NodeId,
            worker_a: NodeId,
            worker_b: NodeId,
            assigned: StdMutex<Vec<NodeId>>,
        }

        impl InferenceMeshPort for SpreadTrackingMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.conductor_id.clone(), "Conductor".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let a = self.worker_a.clone();
                let b = self.worker_b.clone();
                Box::pin(async move {
                    Ok(vec![
                        ElectionCandidate::new(
                            make_manifest(
                                a.as_str(),
                                "Worker A",
                                14,
                                NodeLifecycleState::ModelWarm,
                                false,
                            ),
                            PlatformTarget::LinuxX86_64,
                        ),
                        ElectionCandidate::new(
                            make_manifest(
                                b.as_str(),
                                "Worker B",
                                14,
                                NodeLifecycleState::ModelWarm,
                                false,
                            ),
                            PlatformTarget::LinuxX86_64,
                        ),
                    ])
                })
            }

            fn execute_on_remote_worker(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.assigned.lock().unwrap().push(worker_id.clone());
                Box::pin(async move {
                    // Hold the slot briefly so the concurrent sibling subtask must pick the other worker!
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: format!("done: {user_prompt}"),
                        tokens_generated: 16,
                        tok_per_sec: 30.0,
                        model_id: "qwen-14b".into(),
                        responder_node_id: worker_id.clone(),
                        responder_display_name: worker_id.to_string(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let cid = self.conductor_id.clone();
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: format!("local: {user_prompt}"),
                        tokens_generated: 10,
                        tok_per_sec: 25.0,
                        model_id: "local-32b".into(),
                        responder_node_id: cid,
                        responder_display_name: "Conductor".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let store = SymphonyStore::open_in_memory().unwrap();
        let conductor_id = NodeId::new("node_conductor").unwrap();
        let mesh = Arc::new(SpreadTrackingMesh {
            conductor_id: conductor_id.clone(),
            worker_a: NodeId::new("node_worker_a").unwrap(),
            worker_b: NodeId::new("node_worker_b").unwrap(),
            assigned: StdMutex::new(Vec::new()),
        });
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                conductor_id.as_str(),
                "Conductor",
                32,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        let results = engine
            .delegate_subtasks(vec![
                SubagentTaskSpec {
                    title: "Analyze module A".into(),
                    system_prompt: "sys".into(),
                    user_prompt: "A".into(),
                    workspace: None,
                    worktree_path: None,
                    allow_writes: false,
                    owned_target_files: Vec::new(),
                    prefer_remote_workers: false,
                    base_user_prompt: None,
                    attached_files: Vec::new(),
                    local_context_length: None,
                    single_shot: None,
                    thinking_level: None,
                },
                SubagentTaskSpec {
                    title: "Analyze module B".into(),
                    system_prompt: "sys".into(),
                    user_prompt: "B".into(),
                    workspace: None,
                    worktree_path: None,
                    allow_writes: false,
                    owned_target_files: Vec::new(),
                    prefer_remote_workers: false,
                    base_user_prompt: None,
                    attached_files: Vec::new(),
                    local_context_length: None,
                    single_shot: None,
                    thinking_level: None,
                },
            ])
            .await
            .unwrap();

        assert_eq!(results.len(), 2);
        let used: std::collections::HashSet<String> = mesh
            .assigned
            .lock()
            .unwrap()
            .iter()
            .map(|id| id.to_string())
            .collect();
        assert_eq!(
            used.len(),
            2,
            "expected parallel subtasks to spread across both distinct workers, got {used:?}"
        );
    }

    #[tokio::test]
    async fn phone_yield_while_sibling_worker_busy_hands_off_without_erroring_conductor() {
        use std::sync::Mutex as StdMutex;
        use std::time::Duration;
        use symphony_core::domain::YieldReason;
        use symphony_core::SymphonyError;

        // Reproduces the exact reported failure:
        // - Phone (`node_phone`) and Desktop (`node_desktop`) run parallel subtasks
        // - Conductor has NO local model (local fallback returns Err)
        // - Phone is unlocked and yields/errors while Desktop is still busy computing its task
        // - Conductor must wait for Desktop's slot to free up and hand off the phone's task cleanly
        //   instead of entering an errored state while Desktop is computing.
        struct PhoneYieldBusySiblingMesh {
            conductor_id: NodeId,
            phone_id: NodeId,
            desktop_id: NodeId,
            completions_by_node: StdMutex<Vec<String>>,
        }

        impl InferenceMeshPort for PhoneYieldBusySiblingMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.conductor_id.clone(), "Conductor".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let phone = make_manifest(
                    self.phone_id.as_str(),
                    "Android Phone",
                    3,
                    NodeLifecycleState::ModelWarm,
                    true,
                );
                let desktop = make_manifest(
                    self.desktop_id.as_str(),
                    "Desktop GPU",
                    14,
                    NodeLifecycleState::ModelWarm,
                    true,
                );
                Box::pin(async move {
                    Ok(vec![
                        ElectionCandidate::new(phone, PlatformTarget::Android),
                        ElectionCandidate::new(desktop, PlatformTarget::LinuxX86_64),
                    ])
                })
            }

            fn execute_on_remote_worker(
                &self,
                worker_id: NodeId,
                task_id: Uuid,
                lease_id: Uuid,
                _system_prompt: String,
                user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                let phone_id = self.phone_id.clone();
                let completions = &self.completions_by_node;
                if worker_id == phone_id {
                    return Box::pin(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok(WorkerSubtaskStep::Yielded(YieldEvent {
                            task_id,
                            lease_id,
                            worker_node_id: phone_id,
                            reason: YieldReason::ScreenOn,
                            generated_tokens: 4,
                            partial_output: Some("partial".into()),
                            abort_latency_ms: 15,
                            occurred_at: Utc::now(),
                        }))
                    });
                }
                completions.lock().unwrap().push(worker_id.to_string());
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: format!("desktop completed: {user_prompt}"),
                        tokens_generated: 24,
                        tok_per_sec: 42.0,
                        model_id: "qwen-14b".into(),
                        responder_node_id: worker_id.clone(),
                        responder_display_name: "Desktop GPU".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async move {
                    Err(SymphonyError::Validation(
                        "No local GGUF model installed on Conductor".into(),
                    ))
                })
            }
        }

        let store = SymphonyStore::open_in_memory().unwrap();
        let conductor_id = NodeId::new("node_conductor").unwrap();
        let mesh = Arc::new(PhoneYieldBusySiblingMesh {
            conductor_id: conductor_id.clone(),
            phone_id: NodeId::new("node_phone").unwrap(),
            desktop_id: NodeId::new("node_desktop").unwrap(),
            completions_by_node: StdMutex::new(Vec::new()),
        });
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                conductor_id.as_str(),
                "Conductor",
                32,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        let results = engine
            .delegate_subtasks(vec![
                SubagentTaskSpec {
                    title: "Research Slice 1".into(),
                    system_prompt: "sys".into(),
                    user_prompt: "slice-1".into(),
                    workspace: None,
                    worktree_path: None,
                    allow_writes: false,
                    owned_target_files: Vec::new(),
                    prefer_remote_workers: false,
                    base_user_prompt: None,
                    attached_files: Vec::new(),
                    local_context_length: None,
                    single_shot: None,
                    thinking_level: None,
                },
                SubagentTaskSpec {
                    title: "Research Slice 2".into(),
                    system_prompt: "sys".into(),
                    user_prompt: "slice-2".into(),
                    workspace: None,
                    worktree_path: None,
                    allow_writes: false,
                    owned_target_files: Vec::new(),
                    prefer_remote_workers: false,
                    base_user_prompt: None,
                    attached_files: Vec::new(),
                    local_context_length: None,
                    single_shot: None,
                    thinking_level: None,
                },
            ])
            .await
            .expect("yielded phone subtask should hand off to sibling desktop once its slot frees");

        assert_eq!(results.len(), 2);
        assert!(results
            .iter()
            .all(|r| r.responder_display_name == "Desktop GPU"));
        assert_eq!(mesh.completions_by_node.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn engine_mesh_status_reports_online_available_throttled_and_offline_peers() {
        use symphony_core::store::PairedPeerRecord;
        use symphony_core::SymphonyError;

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

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async { Err(SymphonyError::Network("unused".into())) })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async { Err(SymphonyError::Validation("unused".into())) })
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
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                local_id.as_str(),
                "Mac Conductor",
                32,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh, exec);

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

    #[tokio::test]
    async fn delegate_subtasks_runs_read_only_tool_loop_and_blocks_mutating_tools() {
        let dir = tempfile::tempdir().unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let local_id = NodeId::new("node_conductor").unwrap();
        let worker_id = NodeId::new("node_worker_gpu").unwrap();

        let repo = dir.path().join("game_repo");
        std::fs::create_dir_all(&repo).unwrap();
        let mut content = String::new();
        for i in 1..=300 {
            content.push_str(&format!("let row_{i} = {i};\n"));
        }
        std::fs::write(repo.join("script.js"), &content).unwrap();

        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "games".into(),
            root_path: repo.display().to_string(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(local_id.clone()),
            owner_display_name: Some("Conductor".into()),
            owner_platform: None,
            created_at: Utc::now(),
        };

        struct ToolLoopMesh {
            local_id: NodeId,
            worker_manifest: CapabilityManifest,
            turn_counter: std::sync::atomic::AtomicUsize,
            saw_read_line_300: std::sync::atomic::AtomicBool,
            saw_edit_blocked: std::sync::atomic::AtomicBool,
        }

        impl InferenceMeshPort for ToolLoopMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "Conductor".into()))
            }
            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let c = ElectionCandidate::new(
                    self.worker_manifest.clone(),
                    PlatformTarget::LinuxX86_64,
                )
                .with_cached_models(true);
                Box::pin(async move { Ok(vec![c]) })
            }
            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration(
                        "expected structured tool turn".into(),
                    ))
                })
            }
            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration(
                        "unexpected local fallback".into(),
                    ))
                })
            }
            fn execute_on_remote_worker_with_tools(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                messages: Vec<symphony_inference::AgentChatMessage>,
                openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                let turn = self
                    .turn_counter
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let has_file = openai_tools
                    .iter()
                    .any(|t| t.pointer("/function/name").and_then(|v| v.as_str()) == Some("file"));
                assert!(has_file, "subagent should receive consolidated file tool");

                if turn == 0 {
                    Box::pin(async move {
                        Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: 15,
                            tok_per_sec: 55.0,
                            model_id: "qwen4-35b".into(),
                            responder_node_id: worker_id,
                            responder_display_name: "Linux GPU".into(),
                            tool_calls: vec![
                                symphony_inference::ToolCallRequest {
                                    id: "c_read".into(),
                                    name: "read_file".into(),
                                    arguments: serde_json::json!({
                                        "path": "script.js",
                                        "start_line": 251,
                                        "end_line": 300
                                    }),
                                    thought_signature: None,
                                },
                                symphony_inference::ToolCallRequest {
                                    id: "c_edit".into(),
                                    name: "edit_file".into(),
                                    arguments: serde_json::json!({ "path": "script.js" }),
                                    thought_signature: None,
                                },
                            ],
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        }))
                    })
                } else {
                    for m in &messages {
                        if m.role == "tool" {
                            if let Some(txt) = m.content.as_deref() {
                                if txt.contains("let row_300 = 300;") {
                                    self.saw_read_line_300
                                        .store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                                if txt.contains("not permitted for delegated read-only subagents") {
                                    self.saw_edit_blocked
                                        .store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                            }
                        }
                    }
                    Box::pin(async move {
                        Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                            content: "Inspected script.js through line 300: row_300 confirmed."
                                .into(),
                            tokens_generated: 20,
                            tok_per_sec: 58.0,
                            model_id: "qwen4-35b".into(),
                            responder_node_id: worker_id,
                            responder_display_name: "Linux GPU".into(),
                            tool_calls: Vec::new(),
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        }))
                    })
                }
            }
        }

        let mesh = Arc::new(ToolLoopMesh {
            local_id: local_id.clone(),
            worker_manifest: make_manifest(
                worker_id.as_str(),
                "Linux GPU",
                64,
                NodeLifecycleState::IdleEligible,
                true,
            ),
            turn_counter: std::sync::atomic::AtomicUsize::new(0),
            saw_read_line_300: std::sync::atomic::AtomicBool::new(false),
            saw_edit_blocked: std::sync::atomic::AtomicBool::new(false),
        });
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                local_id.as_str(),
                "Conductor",
                32,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        let results = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Audit script.js".into(),
                system_prompt: "You are a researcher.".into(),
                user_prompt: "Inspect script.js".into(),
                workspace: Some(ws),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: false,
                base_user_prompt: None,
                attached_files: Vec::new(),
                local_context_length: None,
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();

        assert_eq!(results.len(), 1);
        assert!(results[0].content.contains("row_300 confirmed"));
        assert!(mesh
            .saw_read_line_300
            .load(std::sync::atomic::Ordering::SeqCst));
        assert!(mesh
            .saw_edit_blocked
            .load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn coder_subagent_scoped_writes_confine_to_owned_files_and_halt_failover_after_write() {
        let dir = tempfile::tempdir().unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let local_id = NodeId::new("node_conductor").unwrap();
        let worker_id = NodeId::new("node_worker_gpu").unwrap();

        let repo = dir.path().join("scoped_write_repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("owned.js"), "const version = 1;\n").unwrap();
        std::fs::write(repo.join("other.js"), "const secret = 42;\n").unwrap();

        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "games".into(),
            root_path: repo.display().to_string(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(local_id.clone()),
            owner_display_name: Some("Conductor".into()),
            owner_platform: None,
            created_at: Utc::now(),
        };

        struct ScopedWriteMesh {
            local_id: NodeId,
            worker_manifest: CapabilityManifest,
            turn_counter: std::sync::atomic::AtomicUsize,
            saw_outside_blocked: std::sync::atomic::AtomicBool,
        }

        impl InferenceMeshPort for ScopedWriteMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "Conductor".into()))
            }
            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let c = ElectionCandidate::new(
                    self.worker_manifest.clone(),
                    PlatformTarget::LinuxX86_64,
                )
                .with_cached_models(true);
                Box::pin(async move { Ok(vec![c]) })
            }
            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration(
                        "expected structured tool turn".into(),
                    ))
                })
            }
            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration(
                        "unexpected local fallback".into(),
                    ))
                })
            }
            fn execute_on_remote_worker_with_tools(
                &self,
                worker_id: NodeId,
                task_id: Uuid,
                lease_id: Uuid,
                messages: Vec<symphony_inference::AgentChatMessage>,
                openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                let turn = self
                    .turn_counter
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let has_file = openai_tools
                    .iter()
                    .any(|t| t.pointer("/function/name").and_then(|v| v.as_str()) == Some("file"));
                let has_delete = openai_tools.iter().any(|t| {
                    t.pointer("/function/name").and_then(|v| v.as_str()) == Some("delete_file")
                });
                assert!(
                    has_file,
                    "write-enabled coder subagent should receive consolidated file tool"
                );
                assert!(
                    !has_delete,
                    "legacy delete_file must not be exposed to scoped coder subagents"
                );

                if turn == 0 {
                    // Turn 0: attempt to write owned.js (allowed) AND other.js (must be blocked)
                    Box::pin(async move {
                        Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: 12,
                            tok_per_sec: 70.0,
                            model_id: "qwen4-35b".into(),
                            responder_node_id: worker_id,
                            responder_display_name: "Linux GPU".into(),
                            tool_calls: vec![
                                symphony_inference::ToolCallRequest {
                                    id: "w_ok".into(),
                                    name: "edit_file".into(),
                                    arguments: serde_json::json!({
                                        "path": "owned.js",
                                        "target": "const version = 1;",
                                        "replacement": "const version = 2;"
                                    }),
                                    thought_signature: None,
                                },
                                symphony_inference::ToolCallRequest {
                                    id: "w_bad".into(),
                                    name: "edit_file".into(),
                                    arguments: serde_json::json!({
                                        "path": "other.js",
                                        "target": "const secret = 42;",
                                        "replacement": "const secret = 0;"
                                    }),
                                    thought_signature: None,
                                },
                            ],
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        }))
                    })
                } else {
                    for m in &messages {
                        if m.role == "tool"
                            && m.content
                                .as_deref()
                                .map(|t| t.contains("outside this subagent's owned target_files"))
                                .unwrap_or(false)
                        {
                            self.saw_outside_blocked
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                    // Turn 1: simulate worker yield AFTER owned.js was already written — failover must halt!
                    Box::pin(async move {
                        Ok(WorkerSubtaskStep::Yielded(
                            symphony_core::protocol::YieldEvent {
                                task_id,
                                lease_id,
                                worker_node_id: worker_id,
                                reason: YieldReason::ScreenOn,
                                generated_tokens: 0,
                                partial_output: None,
                                abort_latency_ms: 120,
                                occurred_at: Utc::now(),
                            },
                        ))
                    })
                }
            }
        }

        let mesh = Arc::new(ScopedWriteMesh {
            local_id: local_id.clone(),
            worker_manifest: make_manifest(
                worker_id.as_str(),
                "Linux GPU",
                64,
                NodeLifecycleState::IdleEligible,
                true,
            ),
            turn_counter: std::sync::atomic::AtomicUsize::new(0),
            saw_outside_blocked: std::sync::atomic::AtomicBool::new(false),
        });
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                local_id.as_str(),
                "Conductor",
                32,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        let results = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Update owned.js".into(),
                system_prompt: "You are a scoped coder.".into(),
                user_prompt: "Bump version in owned.js".into(),
                workspace: Some(ws),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: true,
                owned_target_files: vec!["owned.js".into()],
                prefer_remote_workers: false,
                base_user_prompt: None,
                attached_files: Vec::new(),
                local_context_length: None,
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].modified_files, vec!["owned.js".to_string()]);
        assert!(results[0]
            .content
            .contains("Failover was halted to avoid duplicate writes"));
        assert!(mesh
            .saw_outside_blocked
            .load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            std::fs::read_to_string(repo.join("owned.js")).unwrap(),
            "const version = 2;\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("other.js")).unwrap(),
            "const secret = 42;\n"
        );
    }

    #[tokio::test]
    async fn delegate_subtasks_fails_over_when_remote_worker_returns_empty_output() {
        let dir = tempfile::tempdir().unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let local_id = NodeId::new("node_conductor").unwrap();
        let android_id = NodeId::new("node_android_phone").unwrap();

        let repo = dir.path().join("empty_failover_repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("game.js"), "function tick() {}\n").unwrap();

        let ws = RegisteredWorkspace {
            id: Uuid::new_v4(),
            name: "playground".into(),
            root_path: repo.display().to_string(),
            default_branch: "main".into(),
            test_command: None,
            owner_node_id: Some(local_id.clone()),
            owner_display_name: Some("macOS".into()),
            owner_platform: None,
            created_at: Utc::now(),
        };

        struct EmptyRemoteMesh {
            local_id: NodeId,
            android_manifest: CapabilityManifest,
            remote_attempts: std::sync::atomic::AtomicUsize,
            local_fallbacks: std::sync::atomic::AtomicUsize,
        }

        impl InferenceMeshPort for EmptyRemoteMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }
            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let c =
                    ElectionCandidate::new(self.android_manifest.clone(), PlatformTarget::Android)
                        .with_cached_models(true);
                Box::pin(async move { Ok(vec![c]) })
            }
            fn execute_on_remote_worker(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_attempts
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async move {
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: String::new(),
                        tokens_generated: 0,
                        tok_per_sec: 0.0,
                        model_id: "gemma-4-e4b".into(),
                        responder_node_id: worker_id,
                        responder_display_name: "Android".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }
            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                self.local_fallbacks
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let lid = self.local_id.clone();
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "Fallback audit: no bugs found.".into(),
                        tokens_generated: 10,
                        tok_per_sec: 65.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: lid,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
            fn execute_on_remote_worker_with_tools(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_attempts
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async move {
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: "   \n ".into(),
                        tokens_generated: 0,
                        tok_per_sec: 0.0,
                        model_id: "gemma-4-e4b".into(),
                        responder_node_id: worker_id,
                        responder_display_name: "Android".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }
            fn execute_on_local_conductor_with_tools(
                &self,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                self.local_fallbacks
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let lid = self.local_id.clone();
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "<|channel>thought\nChecked game.js.<channel|>Audit brief: clean."
                            .into(),
                        tokens_generated: 16,
                        tok_per_sec: 64.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: lid,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let mesh = Arc::new(EmptyRemoteMesh {
            local_id: local_id.clone(),
            android_manifest: make_manifest(
                android_id.as_str(),
                "Android",
                8,
                NodeLifecycleState::IdleEligible,
                true,
            ),
            remote_attempts: std::sync::atomic::AtomicUsize::new(0),
            local_fallbacks: std::sync::atomic::AtomicUsize::new(0),
        });
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                local_id.as_str(),
                "macOS",
                64,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        let results = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Audit game.js".into(),
                system_prompt: "You are a researcher.".into(),
                user_prompt: "Audit game.js".into(),
                workspace: Some(ws),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: false,
                base_user_prompt: None,
                attached_files: Vec::new(),
                local_context_length: None,
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();

        assert_eq!(results.len(), 1);
        assert_eq!(
            mesh.remote_attempts
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            mesh.local_fallbacks
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(results[0].responder_display_name, "macOS");
        assert!(results[0]
            .routing_notes
            .iter()
            .any(|n| n.contains("Android returned empty output")));
        assert_eq!(
            crate::agent_loop::strip_think_blocks(&results[0].content),
            "Audit brief: clean."
        );
    }

    #[tokio::test]
    async fn background_delegate_subtasks_queues_on_remote_worker_without_thrashing_local_conductor(
    ) {
        let store = SymphonyStore::open_in_memory().unwrap();
        let local_id = NodeId::new("node_conductor").unwrap();
        let android_id = NodeId::new("node_android_phone").unwrap();

        struct SingleRemoteMesh {
            local_id: NodeId,
            android_manifest: CapabilityManifest,
            remote_runs: std::sync::atomic::AtomicUsize,
            local_runs: std::sync::atomic::AtomicUsize,
        }

        impl InferenceMeshPort for SingleRemoteMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }
            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let c =
                    ElectionCandidate::new(self.android_manifest.clone(), PlatformTarget::Android)
                        .with_cached_models(true);
                Box::pin(async move { Ok(vec![c]) })
            }
            fn execute_on_remote_worker(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_runs
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: format!("Android audited {user_prompt}"),
                        tokens_generated: 12,
                        tok_per_sec: 18.0,
                        model_id: "gemma-4-e4b".into(),
                        responder_node_id: worker_id,
                        responder_display_name: "Android".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }
            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                self.local_runs
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let lid = self.local_id.clone();
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "local".into(),
                        tokens_generated: 5,
                        tok_per_sec: 60.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: lid,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let mesh = Arc::new(SingleRemoteMesh {
            local_id: local_id.clone(),
            android_manifest: make_manifest(
                android_id.as_str(),
                "Android",
                8,
                NodeLifecycleState::IdleEligible,
                true,
            ),
            remote_runs: std::sync::atomic::AtomicUsize::new(0),
            local_runs: std::sync::atomic::AtomicUsize::new(0),
        });
        let exec = Arc::new(LocalTestExecAdapter {
            host_manifest: make_manifest(
                local_id.as_str(),
                "macOS",
                64,
                NodeLifecycleState::IdleEligible,
                true,
            ),
        });
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        let specs: Vec<SubagentTaskSpec> = (1..=3)
            .map(|i| SubagentTaskSpec {
                title: format!("Game {i}"),
                system_prompt: "sys".into(),
                user_prompt: format!("game-{i}"),
                workspace: None,
                worktree_path: None,
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: true,
                base_user_prompt: None,
                attached_files: Vec::new(),
                local_context_length: None,
                single_shot: None,
                thinking_level: None,
            })
            .collect();

        let results = engine.delegate_subtasks(specs).await.unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(
            mesh.remote_runs.load(std::sync::atomic::Ordering::SeqCst),
            3
        );
        assert_eq!(
            mesh.local_runs.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "background delegation must queue onto remote worker without stealing local Conductor"
        );
    }

    #[tokio::test]
    async fn local_multiturn_subagent_stays_sticky_and_oversized_prompt_skips_small_remote_worker()
    {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("big.js"), "const x = 1;\n".repeat(400)).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("arcade", repo.to_str().unwrap(), "main")
            .unwrap();
        let local_id = NodeId::new("node_conductor").unwrap();
        let android_id = NodeId::new("node_android_8k").unwrap();

        struct StickyLocalAndSmallRemoteMesh {
            local_id: NodeId,
            android_id: NodeId,
            android_available: std::sync::atomic::AtomicBool,
            remote_calls: std::sync::atomic::AtomicUsize,
            local_turn: std::sync::atomic::AtomicUsize,
        }

        impl InferenceMeshPort for StickyLocalAndSmallRemoteMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }
            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let avail = self
                    .android_available
                    .load(std::sync::atomic::Ordering::SeqCst);
                let mut m = make_manifest(
                    self.android_id.as_str(),
                    "Android",
                    8,
                    if avail {
                        NodeLifecycleState::ModelWarm
                    } else {
                        NodeLifecycleState::Computing
                    },
                    true,
                );
                m.compute.context_length = 8_192;
                let c = ElectionCandidate::new(m, PlatformTarget::Android).with_cached_models(true);
                Box::pin(async move { Ok(vec![c]) })
            }
            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Network(
                        "unexpected remote call".into(),
                    ))
                })
            }
            fn execute_on_remote_worker_with_tools(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Network(
                        "unexpected remote tool call".into(),
                    ))
                })
            }
            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let lid = self.local_id.clone();
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "local".into(),
                        tokens_generated: 5,
                        tok_per_sec: 60.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: lid,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
            fn execute_on_local_conductor_with_tools(
                &self,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let t = self
                    .local_turn
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let lid = self.local_id.clone();
                // After Turn 0 completes on macOS, Android frees up and advertises ModelWarm!
                if t == 0 {
                    self.android_available
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return Box::pin(async move {
                        Ok(WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: 10,
                            tok_per_sec: 60.0,
                            model_id: "qwen4-35b".into(),
                            responder_node_id: lid,
                            responder_display_name: "macOS".into(),
                            tool_calls: vec![symphony_inference::ToolCallRequest {
                                id: "rf1".into(),
                                name: "read_file".into(),
                                arguments: serde_json::json!({ "path": "big.js" }),
                                thought_signature: None,
                            }],
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        })
                    });
                }
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "Local synthesis complete.".into(),
                        tokens_generated: 12,
                        tok_per_sec: 60.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: lid,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let mesh = Arc::new(StickyLocalAndSmallRemoteMesh {
            local_id: local_id.clone(),
            android_id,
            android_available: std::sync::atomic::AtomicBool::new(false),
            remote_calls: std::sync::atomic::AtomicUsize::new(0),
            local_turn: std::sync::atomic::AtomicUsize::new(0),
        });
        let exec = Arc::new(LocalWorkspaceExecPort::new(make_manifest(
            local_id.as_str(),
            "macOS",
            64,
            NodeLifecycleState::IdleEligible,
            true,
        )));
        let engine = OrchestratorEngine::new(store, mesh.clone(), exec);

        // 1. Subagent starts on macOS (Android busy on Turn 0), calls read_file, then Android
        //    becomes ModelWarm before Turn 1: Turn 1 MUST stay sticky on macOS.
        let res1 = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Audit big.js".into(),
                system_prompt: "You are a researcher.".into(),
                user_prompt: "Inspect big.js".into(),
                workspace: Some(ws.clone()),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: false,
                base_user_prompt: None,
                attached_files: Vec::new(),
                local_context_length: None,
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();
        assert_eq!(res1[0].responder_display_name, "macOS");
        assert_eq!(
            mesh.remote_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "multi-turn local subagent must stay sticky on macOS instead of migrating mid-task to Android"
        );

        // 2. Fresh Turn 0 with a huge prompt (~10,000+ tokens) while Android (8K ctx) is ModelWarm:
        //    must skip Android with a context routing note and run on macOS instead of overflowing Android.
        let huge_prompt = "const line = 'overflow_test_payload_1234567890';\n".repeat(750);
        let res2 = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Oversized audit".into(),
                system_prompt: "You are a researcher.".into(),
                user_prompt: huge_prompt,
                workspace: Some(ws),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: false,
                base_user_prompt: None,
                attached_files: Vec::new(),
                local_context_length: None,
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();
        assert_eq!(res2[0].responder_display_name, "macOS");
        assert_eq!(
            mesh.remote_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "oversized prompt must never be dispatched to an 8K remote worker"
        );
        assert!(
            res2[0]
                .routing_notes
                .iter()
                .any(|n| n.contains("exceeds 8192 ctx")),
            "expected routing note explaining Android 8K context skip, got: {:?}",
            res2[0].routing_notes
        );
    }

    #[tokio::test]
    async fn per_worker_target_files_budgeting_sizes_mobile_and_desktop_independently_and_on_failover(
    ) {
        use std::sync::Mutex;

        struct HeterogeneousFleetMesh {
            local_id: NodeId,
            android_id: NodeId,
            yield_android: Arc<AtomicBool>,
            android_prompts: Arc<Mutex<Vec<String>>>,
            macos_prompts: Arc<Mutex<Vec<String>>>,
        }

        impl InferenceMeshPort for HeterogeneousFleetMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let android_id = self.android_id.clone();
                Box::pin(async move {
                    let mut m = make_manifest(
                        android_id.as_str(),
                        "Android",
                        4,
                        NodeLifecycleState::ModelWarm,
                        false,
                    );
                    m.os = OsFamily::Android;
                    m.compute.context_length = 8_192;
                    m.compute.bench_tok_per_sec = 9.5;
                    Ok(vec![ElectionCandidate::new(m, PlatformTarget::Android)])
                })
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration("unused".into()))
                })
            }

            fn execute_on_remote_worker_with_tools(
                &self,
                worker_id: NodeId,
                task_id: Uuid,
                lease_id: Uuid,
                messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                let yield_flag = Arc::clone(&self.yield_android);
                let prompts = Arc::clone(&self.android_prompts);
                Box::pin(async move {
                    let user_text = messages
                        .get(1)
                        .and_then(|m| m.content.clone())
                        .unwrap_or_default();
                    prompts.lock().unwrap().push(user_text);
                    if yield_flag.load(Ordering::SeqCst) {
                        return Ok(WorkerSubtaskStep::Yielded(YieldEvent {
                            worker_node_id: worker_id,
                            task_id,
                            lease_id,
                            reason: YieldReason::ThermalSpike,
                            abort_latency_ms: 42,
                            generated_tokens: 0,
                            partial_output: None,
                            occurred_at: Utc::now(),
                        }));
                    }
                    // Hold Android's 1/1 slot long enough so sibling subtask spills to macOS.
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: "Android scan done.".into(),
                        tokens_generated: 12,
                        tok_per_sec: 9.5,
                        model_id: "gemma-4-e4b".into(),
                        responder_node_id: worker_id,
                        responder_display_name: "Android".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration("unused".into()))
                })
            }

            fn execute_on_local_conductor_with_tools(
                &self,
                messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let local_id = self.local_id.clone();
                let prompts = Arc::clone(&self.macos_prompts);
                Box::pin(async move {
                    let user_text = messages
                        .get(1)
                        .and_then(|m| m.content.clone())
                        .unwrap_or_default();
                    prompts.lock().unwrap().push(user_text);
                    Ok(WorkerCompletionPayload {
                        content: "macOS scan done.".into(),
                        tokens_generated: 20,
                        tok_per_sec: 48.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: local_id,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("arcade", repo.display().to_string(), "main")
            .unwrap();

        let local_id = NodeId::new("node_macos_local").unwrap();
        let android_id = NodeId::new("node_android_8k").unwrap();
        let yield_android = Arc::new(AtomicBool::new(false));
        let android_prompts = Arc::new(Mutex::new(Vec::new()));
        let macos_prompts = Arc::new(Mutex::new(Vec::new()));

        let mesh = Arc::new(HeterogeneousFleetMesh {
            local_id: local_id.clone(),
            android_id,
            yield_android: Arc::clone(&yield_android),
            android_prompts: Arc::clone(&android_prompts),
            macos_prompts: Arc::clone(&macos_prompts),
        });
        let host_manifest = make_manifest(
            local_id.as_str(),
            "macOS",
            35,
            NodeLifecycleState::ModelWarm,
            true,
        );
        let exec_port: Arc<dyn WorkspaceExecPort> =
            Arc::new(LocalTestExecAdapter { host_manifest });
        let engine = OrchestratorEngine::new(store, mesh, exec_port);

        let html_content = format!("<html>{}HTML_TAIL</html>", "h".repeat(2_200));
        let js_content = format!("// start\n{}JS_TAIL_MARKER", "const x = 1;\n".repeat(1_400));
        let make_spec = |title: &str| SubagentTaskSpec {
            title: title.into(),
            system_prompt: "You are a researcher.".into(),
            user_prompt: "fallback".into(),
            workspace: Some(ws.clone()),
            worktree_path: Some(repo.display().to_string()),
            allow_writes: false,
            owned_target_files: Vec::new(),
            prefer_remote_workers: false,
            base_user_prompt: Some("Scan for bugs.".into()),
            attached_files: vec![
                SubagentAttachedFile {
                    path: "index.html".into(),
                    content: Some(html_content.clone()),
                    truncated_by_tool: false,
                    status_note: None,
                },
                SubagentAttachedFile {
                    path: "script.js".into(),
                    content: Some(js_content.clone()),
                    truncated_by_tool: false,
                    status_note: None,
                },
            ],
            local_context_length: Some(65_536),
            single_shot: None,
            thinking_level: None,
        };

        // 1. Concurrent 2-subtask batch: one runs on 8K Android (chunked), sibling spills to 65K macOS (full).
        let results = engine
            .delegate_subtasks(vec![make_spec("Game A"), make_spec("Game B")])
            .await
            .unwrap();
        assert_eq!(results.len(), 2);

        let a_prompts = android_prompts.lock().unwrap().clone();
        let m_prompts = macos_prompts.lock().unwrap().clone();
        assert_eq!(a_prompts.len(), 1, "expected one subtask to run on Android");
        assert_eq!(
            m_prompts.len(),
            1,
            "expected sibling subtask to spill to macOS"
        );

        // Android (8K) gets full small index.html via water-filling, clipped script.js with read_file note.
        assert!(a_prompts[0].contains("HTML_TAIL"));
        assert!(!a_prompts[0].contains("JS_TAIL_MARKER"));
        assert!(a_prompts[0].contains("partially truncated to fit the initial attachment budget"));
        assert!(a_prompts[0].len() < 12_000);

        // macOS (65K) gets BOTH full index.html AND full 18K script.js with zero truncation.
        assert!(m_prompts[0].contains("HTML_TAIL"));
        assert!(m_prompts[0].contains("JS_TAIL_MARKER"));
        assert!(!m_prompts[0].contains("partially truncated to fit the initial attachment budget"));

        // 2. Failover from 8K Android yield -> 65K macOS must re-render at 65K full budget!
        yield_android.store(true, Ordering::SeqCst);
        let failover_res = engine
            .delegate_subtasks(vec![make_spec("Failover Game")])
            .await
            .unwrap();
        assert_eq!(failover_res[0].responder_display_name, "macOS");
        let m_prompts_after = macos_prompts.lock().unwrap().clone();
        assert_eq!(m_prompts_after.len(), 2);
        assert!(
            m_prompts_after[1].contains("JS_TAIL_MARKER"),
            "failover to 65K macOS must receive the full desktop-budgeted file, not Android's 8K chunk"
        );
        assert!(!m_prompts_after[1]
            .contains("partially truncated to fit the initial attachment budget"));
    }

    #[tokio::test]
    async fn ad_hoc_subagent_yield_preserves_partial_output_turn_provenance_and_handoff_context() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Mutex;

        struct YieldWithPartialMesh {
            local_id: NodeId,
            android_id: NodeId,
            android_calls: Arc<AtomicUsize>,
            local_seen_messages: Arc<Mutex<Vec<Vec<symphony_inference::AgentChatMessage>>>>,
        }

        impl InferenceMeshPort for YieldWithPartialMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let android_id = self.android_id.clone();
                Box::pin(async move {
                    let mut m = make_manifest(
                        android_id.as_str(),
                        "Android",
                        4,
                        NodeLifecycleState::ModelWarm,
                        true,
                    );
                    m.compute.loaded_model = Some("gemma-4-e4b".into());
                    m.compute.context_length = 8_192;
                    m.compute.bench_tok_per_sec = 7.8;
                    Ok(vec![ElectionCandidate::new(m, PlatformTarget::Android)])
                })
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration("unused".into()))
                })
            }

            fn execute_on_remote_worker_with_tools_streaming(
                &self,
                worker_id: NodeId,
                task_id: Uuid,
                lease_id: Uuid,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
                on_token_progress: Option<Arc<dyn Fn(u32) + Send + Sync>>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                let calls = Arc::clone(&self.android_calls);
                Box::pin(async move {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    if let Some(ref cb) = on_token_progress {
                        cb(16);
                        cb(64);
                    }
                    if n == 0 {
                        // Turn 1 succeeds on Android with a read_file tool call.
                        Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: 34,
                            tok_per_sec: 7.8,
                            model_id: "gemma-4-e4b".into(),
                            responder_node_id: worker_id,
                            responder_display_name: "Android".into(),
                            tool_calls: vec![symphony_inference::ToolCallRequest {
                                id: "call_read_pong".into(),
                                name: "read_file".into(),
                                arguments: serde_json::json!({
                                    "path": "script.js",
                                    "start_line": 1,
                                    "end_line": 20
                                }),
                                thought_signature: None,
                            }],
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        }))
                    } else {
                        // Turn 2 yields mid-draft due to ThermalSpike with partial findings.
                        Ok(WorkerSubtaskStep::Yielded(YieldEvent {
                            worker_node_id: worker_id,
                            task_id,
                            lease_id,
                            reason: YieldReason::ThermalSpike,
                            abort_latency_ms: 28,
                            generated_tokens: 185,
                            partial_output: Some(
                                "<think>Checking keydown/keyup</think>\nMajor 1: Stuck-key case mismatch in script.js:161."
                                    .into(),
                            ),
                            occurred_at: Utc::now(),
                        }))
                    }
                })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async {
                    Err(symphony_core::SymphonyError::Orchestration("unused".into()))
                })
            }

            fn execute_on_local_conductor_with_tools(
                &self,
                messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let local_id = self.local_id.clone();
                let seen = Arc::clone(&self.local_seen_messages);
                Box::pin(async move {
                    seen.lock().unwrap().push(messages);
                    Ok(WorkerCompletionPayload {
                        content: "Completed Pong review after failover.".into(),
                        tokens_generated: 90,
                        tok_per_sec: 56.6,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: local_id,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("script.js"), "console.log('pong');\n").unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("arcade", repo.display().to_string(), "main")
            .unwrap();
        let local_id = NodeId::new("node_macos_local").unwrap();
        let android_id = NodeId::new("node_android_peer").unwrap();
        let local_seen = Arc::new(Mutex::new(Vec::new()));
        let mesh = Arc::new(YieldWithPartialMesh {
            local_id: local_id.clone(),
            android_id,
            android_calls: Arc::new(AtomicUsize::new(0)),
            local_seen_messages: Arc::clone(&local_seen),
        });
        let host_manifest = make_manifest(
            local_id.as_str(),
            "macOS",
            35,
            NodeLifecycleState::ModelWarm,
            true,
        );
        let exec_port: Arc<dyn WorkspaceExecPort> =
            Arc::new(LocalTestExecAdapter { host_manifest });
        let engine = OrchestratorEngine::new(store, mesh, exec_port);

        let (prog_tx, mut prog_rx) = tokio::sync::mpsc::unbounded_channel();
        let results = engine
            .delegate_subtasks_with_progress(
                vec![SubagentTaskSpec {
                    title: "Bug-scan Pong".into(),
                    system_prompt: "You are a researcher.".into(),
                    user_prompt: "Scan script.js for bugs.".into(),
                    workspace: Some(ws),
                    worktree_path: Some(repo.display().to_string()),
                    allow_writes: false,
                    owned_target_files: Vec::new(),
                    prefer_remote_workers: false,
                    base_user_prompt: None,
                    attached_files: Vec::new(),
                    local_context_length: Some(65_536),
                    single_shot: None,
                    thinking_level: None,
                }],
                "call-yield-1".into(),
                Some(prog_tx),
            )
            .await
            .unwrap();

        assert_eq!(results.len(), 1);
        let res = &results[0];
        assert_eq!(res.responder_display_name, "macOS");
        assert!(
            res.routing_notes
                .iter()
                .any(|n| n.contains("Android yielded (ThermalSpike, 185 tok on turn 2)")),
            "expected routing note with token count & turn, got: {:?}",
            res.routing_notes
        );
        assert!(
            res.turn_history
                .iter()
                .any(|t| t.contains("Turn 1: Android") && t.contains("file(read script.js")),
            "expected Android Turn 1 tool call in turn_history, got: {:?}",
            res.turn_history
        );
        assert!(
            res.turn_history
                .iter()
                .any(|t| t.contains("Turn 2: Android yielded (ThermalSpike, 185 tok)")),
            "expected Android Turn 2 yield in turn_history, got: {:?}",
            res.turn_history
        );
        assert!(
            res.turn_history
                .iter()
                .any(|t| t.contains("Turn 2: macOS") && t.contains("final response")),
            "expected macOS Turn 2 completion in turn_history, got: {:?}",
            res.turn_history
        );
        let partial = res
            .yielded_partial_output
            .as_deref()
            .expect("expected yielded_partial_output to be preserved");
        assert!(partial.contains("Stuck-key case mismatch"));
        assert!(!partial.contains("<think>"));

        // Failover worker must receive the transient handoff checkpoint containing Android's partial draft.
        let captured = local_seen.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert!(
            captured[0].iter().any(|m| m
                .content
                .as_deref()
                .unwrap_or("")
                .contains("[Handoff Context:")
                && m.content
                    .as_deref()
                    .unwrap_or("")
                    .contains("Stuck-key case mismatch")),
            "expected failover turn to include Android partial draft handoff context"
        );

        // Live progress stream must have observed streamed token updates & turn numbers.
        let mut saw_streamed_tokens = false;
        while let Ok(ev) = prog_rx.try_recv() {
            if ev.tokens_generated.is_some_and(|t| t >= 64) && ev.turn.is_some() {
                saw_streamed_tokens = true;
            }
        }
        assert!(
            saw_streamed_tokens,
            "expected live SubagentProgressUpdate with streamed tokens and turn number"
        );
    }

    #[tokio::test]
    async fn small_ctx_subagent_pages_large_file_with_line_boundary_clipping() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Mutex;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();
        let html = "<!DOCTYPE html>\n<html><body><canvas id=\"b\"></canvas></body></html>\n";
        let mut css = String::new();
        for i in 1..=60 {
            css.push_str(&format!(
                ".rule-{i:03} {{ color: #22d3ee; padding: 4px; }}\n"
            ));
        }
        let mut js = String::new();
        for i in 1..=320 {
            js.push_str(&format!(
                "function step_{i:03}() {{ return {i} + 42; /* pad_padding_line */ }}\n"
            ));
        }
        std::fs::write(repo.join("index.html"), html).unwrap();
        std::fs::write(repo.join("styles.css"), &css).unwrap();
        std::fs::write(repo.join("script.js"), &js).unwrap();

        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("pong-paging", repo.display().to_string(), "main")
            .unwrap();
        let local_id = NodeId::new("node_local_paging").unwrap();
        let android_id = NodeId::new("node_android_8k_paging").unwrap();
        let host_manifest = make_manifest(
            local_id.as_str(),
            "macOS",
            35,
            NodeLifecycleState::ModelWarm,
            true,
        );

        let observed_turns: Arc<Mutex<Vec<Vec<symphony_inference::AgentChatMessage>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let observed_turns_clone = observed_turns.clone();

        struct PagingAndroidMesh {
            local_id: NodeId,
            android_id: NodeId,
            turn: AtomicUsize,
            observed_turns: Arc<Mutex<Vec<Vec<symphony_inference::AgentChatMessage>>>>,
        }

        impl InferenceMeshPort for PagingAndroidMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let mut m = make_manifest(
                    self.android_id.as_str(),
                    "Android",
                    4,
                    NodeLifecycleState::ModelWarm,
                    true,
                );
                m.os = OsFamily::Android;
                m.compute.loaded_model = Some("gemma-4-e4b".into());
                m.compute.context_length = 8_192;
                m.compute.bench_tok_per_sec = 8.0;
                Box::pin(async move {
                    Ok(vec![ElectionCandidate {
                        manifest: m,
                        platform: PlatformTarget::Android,
                        has_cached_models: true,
                        peer_profile: None,
                    }])
                })
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async { Err(symphony_core::SymphonyError::Inference("unused".into())) })
            }

            fn execute_on_remote_worker_with_tools(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.observed_turns.lock().unwrap().push(messages.clone());
                let t = self.turn.fetch_add(1, Ordering::SeqCst);
                let user_t0 = messages
                    .get(1)
                    .and_then(|m| m.content.as_deref())
                    .unwrap_or("");
                let last_tool = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == "tool")
                    .and_then(|m| m.content.as_deref())
                    .unwrap_or("");

                // Extract `start_line=N` from the continuation note so we simulate a real model paging forward.
                let extract_next_start = |text: &str| -> usize {
                    text.rsplit_once("start_line=")
                        .and_then(|(_, rest)| {
                            let digits: String =
                                rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                            digits.parse::<usize>().ok()
                        })
                        .unwrap_or(100)
                };

                let payload = match t {
                    0 => {
                        let next_start = extract_next_start(user_t0);
                        WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: 40,
                            tok_per_sec: 9.0,
                            model_id: "gemma-4-e4b".into(),
                            responder_node_id: worker_id,
                            responder_display_name: "Android".into(),
                            tool_calls: vec![symphony_inference::ToolCallRequest {
                                id: "call_page_1".into(),
                                name: "read_file".into(),
                                arguments: serde_json::json!({
                                    "path": "script.js",
                                    "start_line": next_start
                                }),
                                thought_signature: None,
                            }],
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        }
                    }
                    1 => {
                        let next_start = extract_next_start(last_tool);
                        WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: 40,
                            tok_per_sec: 8.2,
                            model_id: "gemma-4-e4b".into(),
                            responder_node_id: worker_id,
                            responder_display_name: "Android".into(),
                            tool_calls: vec![symphony_inference::ToolCallRequest {
                                id: "call_page_2".into(),
                                name: "read_file".into(),
                                arguments: serde_json::json!({
                                    "path": "script.js",
                                    "start_line": next_start,
                                    "end_line": 320
                                }),
                                thought_signature: None,
                            }],
                            prompt_tokens: None,
                            prefill_ms: None,
                            truncated: false,
                        }
                    }
                    _ => WorkerCompletionPayload {
                        content: "Inspected all pages cleanly.".into(),
                        tokens_generated: 60,
                        tok_per_sec: 7.5,
                        model_id: "gemma-4-e4b".into(),
                        responder_node_id: worker_id,
                        responder_display_name: "Android".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    },
                };
                Box::pin(async move { Ok(WorkerSubtaskStep::Completed(payload)) })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async { Err(symphony_core::SymphonyError::Inference("unused".into())) })
            }
        }

        let exec_port: Arc<dyn WorkspaceExecPort> =
            Arc::new(LocalTestExecAdapter { host_manifest });
        let read_attached = |path: &str| {
            let ep = exec_port.clone();
            let ws_c = ws.clone();
            let wt = repo.display().to_string();
            let p = path.to_string();
            async move {
                let out = ep
                    .execute_tool(
                        ws_c,
                        wt,
                        "read_file".into(),
                        serde_json::json!({ "path": p.clone(), "start_line": 1, "end_line": 1500 }),
                    )
                    .await
                    .unwrap();
                SubagentAttachedFile {
                    path: p,
                    content: Some(out.output),
                    truncated_by_tool: false,
                    status_note: None,
                }
            }
        };
        let attached_files = vec![
            read_attached("index.html").await,
            read_attached("styles.css").await,
            read_attached("script.js").await,
        ];

        let mesh = Arc::new(PagingAndroidMesh {
            local_id,
            android_id,
            turn: AtomicUsize::new(0),
            observed_turns: observed_turns_clone,
        });
        let engine = OrchestratorEngine::new(store, mesh, exec_port);
        let results = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Audit pong".into(),
                system_prompt: "You are a researcher.".into(),
                user_prompt: "Audit pong files.".into(),
                workspace: Some(ws),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: false,
                base_user_prompt: Some("Audit pong files.".into()),
                attached_files,
                local_context_length: Some(65_536),
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();

        assert_eq!(results.len(), 1);
        let res = &results[0];
        assert_eq!(res.responder_display_name, "Android");
        // Attachment summary accurately reflects full html/css + truncated script.js.
        assert_eq!(res.attachment_summary.len(), 3);
        assert_eq!(res.attachment_summary[0], "index.html (1-2/2)");
        assert_eq!(res.attachment_summary[1], "styles.css (1-60/60)");
        assert!(
            res.attachment_summary[2].starts_with("script.js (1-")
                && res.attachment_summary[2].ends_with("/320 truncated)"),
            "unexpected script.js attachment_summary: {:?}",
            res.attachment_summary
        );

        // Turn 1 tool history reports the exact delivered line range + `[truncated]`.
        assert!(
            res.turn_history[0].contains("file(read script.js:")
                && res.turn_history[0].contains("/320 [truncated])"),
            "expected delivered line range + [truncated] in Turn 1 trace, got: {:?}",
            res.turn_history
        );

        let turns = observed_turns.lock().unwrap();
        assert_eq!(turns.len(), 3, "expected 3 turns (2 reads + final)");

        // Turn 2 (after 1st read_file) preserves Turn-0 attachments intact for KV-cache reuse,
        // and the 1st read_file tool result has an explicit line continuation hint.
        let t1_user0 = turns[1][1].content.as_deref().unwrap_or("");
        assert!(
            t1_user0.contains("--- File: `index.html` ---"),
            "Turn 2 must keep Turn-0 attachments intact for KV-cache reuse"
        );
        let t1_tool_out = turns[1][3].content.as_deref().unwrap_or("");
        assert!(
            t1_tool_out.contains(
                "to fit subagent context; call `file` with `action=\"read\"`, `start_line="
            ),
            "expected explicit continuation hint in capped Turn-1 file(read) output: {t1_tool_out}"
        );
    }

    #[tokio::test]
    async fn small_edge_peer_with_complete_attachments_omits_tools_and_uses_invariant_system_prompt(
    ) {
        use std::sync::Mutex;

        let store = SymphonyStore::open_in_memory().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("arcade");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("chunk1.js"), "function a() { return 1; }\n").unwrap();
        std::fs::write(repo.join("chunk2.js"), "function b() { return 2; }\n").unwrap();

        let ws = store
            .register_workspace("arcade", repo.to_string_lossy(), "main")
            .unwrap();
        let local_id = NodeId::new("node_macos_single_shot").unwrap();
        let android_id = NodeId::new("node_android_single_shot").unwrap();
        let host_manifest = make_manifest(
            "node_macos_single_shot",
            "macOS",
            35,
            NodeLifecycleState::ActiveUser,
            true,
        );

        let observed_calls: Arc<Mutex<Vec<(String, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        struct CapturingSmallPeerMesh {
            local_id: NodeId,
            android_id: NodeId,
            observed_calls: Arc<Mutex<Vec<(String, usize)>>>,
        }
        impl InferenceMeshPort for CapturingSmallPeerMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let mut m = make_manifest(
                    self.android_id.as_str(),
                    "Android",
                    4,
                    NodeLifecycleState::ModelWarm,
                    false,
                );
                m.os = OsFamily::Android;
                m.compute.context_length = 8_192;
                m.compute.bench_tok_per_sec = 4.5;
                Box::pin(
                    async move { Ok(vec![ElectionCandidate::new(m, PlatformTarget::Android)]) },
                )
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                Box::pin(async { Err(symphony_core::SymphonyError::Inference("unused".into())) })
            }

            fn execute_on_remote_worker_with_tools_streaming(
                &self,
                worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                messages: Vec<symphony_inference::AgentChatMessage>,
                openai_tools: Vec<serde_json::Value>,
                _on_token_progress: Option<Arc<dyn Fn(u32) + Send + Sync>>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                let sys = messages
                    .first()
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                self.observed_calls
                    .lock()
                    .unwrap()
                    .push((sys, openai_tools.len()));
                Box::pin(async move {
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: "Verified: clean.".into(),
                        tokens_generated: 120,
                        tok_per_sec: 5.0,
                        model_id: "gemma-4-e4b".into(),
                        responder_node_id: worker_id,
                        responder_display_name: "Android".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: Some(900),
                        prefill_ms: Some(12_400),
                        truncated: true,
                    }))
                })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                Box::pin(async { Err(symphony_core::SymphonyError::Inference("unused".into())) })
            }
        }

        let exec_port: Arc<dyn WorkspaceExecPort> =
            Arc::new(LocalTestExecAdapter { host_manifest });
        let mesh = Arc::new(CapturingSmallPeerMesh {
            local_id,
            android_id,
            observed_calls: Arc::clone(&observed_calls),
        });
        let engine = OrchestratorEngine::new(store, mesh, exec_port);
        let mk_spec = |title: &str, file: &str, body: &str| SubagentTaskSpec {
            title: title.into(),
            system_prompt: "Original tool-enabled system prompt.".into(),
            user_prompt: format!("Subtask: {title}\n\nCheck {file}."),
            workspace: Some(ws.clone()),
            worktree_path: Some(repo.display().to_string()),
            allow_writes: false,
            owned_target_files: Vec::new(),
            prefer_remote_workers: true,
            base_user_prompt: Some(format!("Subtask: {title}\n\nCheck {file}.")),
            attached_files: vec![SubagentAttachedFile {
                path: file.into(),
                content: Some(format!("File: {file} (lines 1-1 of 1)\n    1 | {body}")),
                truncated_by_tool: false,
                status_note: None,
            }],
            local_context_length: Some(65_536),
            single_shot: None,
            thinking_level: None,
        };

        let results = engine
            .delegate_subtasks(vec![
                mk_spec("Chunk 1", "chunk1.js", "function a() { return 1; }"),
                mk_spec("Chunk 2", "chunk2.js", "function b() { return 2; }"),
            ])
            .await
            .unwrap();

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].prefill_ms, Some(12_400));
        assert!(results[0].truncated);
        assert!(
            results[0].turn_history[0].contains("prompt 900 tok (12.4s prefill, 72.6 tok/s)")
                && results[0].turn_history[0].contains("gen 120 tok (5.0 tok/s)")
                && results[0].turn_history[0].contains("truncated"),
            "expected explicit prompt/prefill + gen/decode + truncated in execution trace: {:?}",
            results[0].turn_history
        );

        let calls = observed_calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].1, 0,
            "complete attachment on small edge peer must omit tool schemas"
        );
        assert_eq!(
            calls[1].1, 0,
            "second sibling chunk must also omit tool schemas"
        );
        assert_eq!(
            calls[0].0, calls[1].0,
            "sibling chunks must share an identical system prompt for KV-cache prefix reuse"
        );
    }

    #[test]
    fn worker_ranking_penalizes_hot_and_unreliable_peers() {
        let mut healthy = make_manifest(
            "node_android_cool",
            "Cool Android",
            4,
            NodeLifecycleState::ModelWarm,
            false,
        );
        healthy.os = OsFamily::Android;
        healthy.compute.bench_tok_per_sec = 4.0;
        healthy.power.battery_temp_c = Some(33.0);

        let mut hot_flaky = make_manifest(
            "node_android_hot",
            "Hot Android",
            4,
            NodeLifecycleState::ModelWarm,
            false,
        );
        hot_flaky.os = OsFamily::Android;
        hot_flaky.compute.bench_tok_per_sec = 7.0; // Higher raw tok/s, but hot + flaky!
        hot_flaky.power.thermal = ThermalStatus::Fair;
        hot_flaky.power.battery_temp_c = Some(41.0);

        let bad_profile = PeerModelProfile {
            node_id: hot_flaky.node_id.clone(),
            model_id: "gemma-4-e4b".into(),
            completed_turns: 2,
            yield_count: 3,
            truncation_count: 2,
            error_count: 1,
            ema_decode_tok_per_sec: Some(2.0),
            ema_prefill_ms: Some(90_000.0),
            ema_prefill_tok_per_sec: Some(18.0),
            last_updated_at: Utc::now(),
        };

        let candidates = vec![
            ElectionCandidate::new(hot_flaky, PlatformTarget::Android)
                .with_peer_profile(Some(bad_profile)),
            ElectionCandidate::new(healthy.clone(), PlatformTarget::Android),
        ];

        let ranked = rank_workers_for_subtask(false, &candidates, &[]);
        assert_eq!(
            ranked.first().map(NodeId::as_str),
            Some("node_android_cool"),
            "cool reliable peer should outrank thermally warm, frequently yielding peer"
        );
    }

    #[test]
    fn worker_ranking_with_size_prefers_edge_for_small_reads_and_desktop_for_heavy_reads() {
        let mut phone = make_manifest(
            "node_phone",
            "Android Phone",
            4,
            NodeLifecycleState::ModelWarm,
            false,
        );
        phone.os = OsFamily::Android;
        phone.compute.context_length = 8_192;
        phone.compute.bench_tok_per_sec = 10.0;

        let mut desktop = make_manifest(
            "node_desktop",
            "Linux Desktop",
            32,
            NodeLifecycleState::ModelWarm,
            true,
        );
        desktop.os = OsFamily::Linux;
        desktop.compute.context_length = 32_768;
        desktop.compute.bench_tok_per_sec = 45.0;

        let candidates = vec![
            ElectionCandidate::new(phone, PlatformTarget::Android),
            ElectionCandidate::new(desktop, PlatformTarget::LinuxX86_64),
        ];
        let empty = HashMap::new();

        // Small read-only job (2K tok) -> phone absorbs lightweight read.
        let small =
            rank_workers_for_subtask_with_size(false, &candidates, &[], &empty, 1, None, 2_000);
        assert_eq!(small.first().map(NodeId::as_str), Some("node_phone"));

        // Heavy read-only job (8K tok) -> desktop outranks phone.
        let heavy =
            rank_workers_for_subtask_with_size(false, &candidates, &[], &empty, 1, None, 8_000);
        assert_eq!(heavy.first().map(NodeId::as_str), Some("node_desktop"));
    }

    #[tokio::test]
    async fn capacity_guardrails_skip_oversized_low_ram_and_heavy_write_jobs_on_small_peers() {
        use std::sync::atomic::AtomicUsize;

        struct GuardrailTestMesh {
            local_id: NodeId,
            remote_candidates: Vec<ElectionCandidate>,
            remote_calls: Arc<AtomicUsize>,
            local_calls: Arc<AtomicUsize>,
        }

        impl InferenceMeshPort for GuardrailTestMesh {
            fn local_node_identity(&self) -> Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>> {
                let list = self.remote_candidates.clone();
                Box::pin(async move { Ok(list) })
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: "remote".into(),
                        tokens_generated: 10,
                        tok_per_sec: 10.0,
                        model_id: "gemma-4b".into(),
                        responder_node_id: NodeId::new("node_remote").unwrap(),
                        responder_display_name: "Remote".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }

            fn execute_on_remote_worker_with_tools(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
                self.remote_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(WorkerSubtaskStep::Completed(WorkerCompletionPayload {
                        content: "remote".into(),
                        tokens_generated: 10,
                        tok_per_sec: 10.0,
                        model_id: "gemma-4b".into(),
                        responder_node_id: NodeId::new("node_remote").unwrap(),
                        responder_display_name: "Remote".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    }))
                })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let local_id = self.local_id.clone();
                self.local_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "local".into(),
                        tokens_generated: 10,
                        tok_per_sec: 48.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: local_id,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }

            fn execute_on_local_conductor_with_tools(
                &self,
                _messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
                let local_id = self.local_id.clone();
                self.local_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content: "local".into(),
                        tokens_generated: 10,
                        tok_per_sec: 48.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: local_id,
                        responder_display_name: "macOS".into(),
                        tool_calls: Vec::new(),
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
                    })
                })
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("guardrails", repo.display().to_string(), "main")
            .unwrap();
        let local_id = NodeId::new("node_local_host").unwrap();
        let host_manifest = make_manifest(
            local_id.as_str(),
            "macOS",
            35,
            NodeLifecycleState::ModelWarm,
            true,
        );
        let exec_port: Arc<dyn WorkspaceExecPort> =
            Arc::new(LocalTestExecAdapter { host_manifest });

        // 1. 8K Android edge peer + 20K+ raw-token multi-file job -> must skip phone, run locally.
        let mut phone_8k = make_manifest(
            "node_phone_8k",
            "Android 8K",
            4,
            NodeLifecycleState::ModelWarm,
            false,
        );
        phone_8k.os = OsFamily::Android;
        phone_8k.compute.context_length = 8_192;
        phone_8k.compute.bench_tok_per_sec = 9.0;
        phone_8k.compute.free_mem_mb = 3_000;

        // Also include a cold low-RAM peer (14B model needing ~9.8 GB, only 2 GB free) -> skipped.
        let mut cold_low_ram = make_manifest(
            "node_cold_low_ram",
            "Cold Low RAM",
            14,
            NodeLifecycleState::IdleEligible,
            false,
        );
        cold_low_ram.os = OsFamily::Linux;
        cold_low_ram.compute.loaded_model = None;
        cold_low_ram.compute.free_mem_mb = 2_000;
        cold_low_ram.compute.context_length = 32_768;

        let remote_calls = Arc::new(AtomicUsize::new(0));
        let local_calls = Arc::new(AtomicUsize::new(0));
        let mesh = Arc::new(GuardrailTestMesh {
            local_id: local_id.clone(),
            remote_candidates: vec![
                ElectionCandidate::new(phone_8k.clone(), PlatformTarget::Android),
                ElectionCandidate::new(cold_low_ram, PlatformTarget::LinuxX86_64)
                    .with_cached_models(true),
            ],
            remote_calls: Arc::clone(&remote_calls),
            local_calls: Arc::clone(&local_calls),
        });
        let engine = OrchestratorEngine::new(store.clone(), mesh, Arc::clone(&exec_port));

        let huge_file = "fn step() { let x = 1; }\n".repeat(3_500); // ~87.5K chars (~21.8K tok)
        let res = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Huge audit".into(),
                system_prompt: "You are an auditor.".into(),
                user_prompt: "fallback".into(),
                workspace: Some(ws.clone()),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: false,
                owned_target_files: Vec::new(),
                prefer_remote_workers: false,
                base_user_prompt: Some("Audit this large module.".into()),
                attached_files: vec![SubagentAttachedFile {
                    path: "src/big.rs".into(),
                    content: Some(huge_file),
                    truncated_by_tool: false,
                    status_note: None,
                }],
                local_context_length: Some(65_536),
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();
        assert_eq!(res[0].responder_display_name, "macOS");
        assert_eq!(remote_calls.load(Ordering::SeqCst), 0);
        assert_eq!(local_calls.load(Ordering::SeqCst), 1);

        // 2. Multi-file allow_writes subtask -> must skip 4B/8K Android phone, run locally.
        let res_write = engine
            .delegate_subtasks(vec![SubagentTaskSpec {
                title: "Multi-file edit".into(),
                system_prompt: "You are a coder.".into(),
                user_prompt: "Edit both files.".into(),
                workspace: Some(ws),
                worktree_path: Some(repo.display().to_string()),
                allow_writes: true,
                owned_target_files: vec!["src/a.rs".into(), "src/b.rs".into()],
                prefer_remote_workers: false,
                base_user_prompt: Some("Update src/a.rs and src/b.rs.".into()),
                attached_files: Vec::new(),
                local_context_length: Some(65_536),
                single_shot: None,
                thinking_level: None,
            }])
            .await
            .unwrap();
        assert_eq!(res_write[0].responder_display_name, "macOS");
        assert_eq!(remote_calls.load(Ordering::SeqCst), 0);
        assert_eq!(local_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn local_only_delegate_subtasks_runs_sequentially_and_propagates_thinking_level() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;
        use symphony_core::domain::ThinkingLevel;

        struct LocalSequentialMesh {
            local_id: NodeId,
            in_flight: Arc<AtomicUsize>,
            max_in_flight: Arc<AtomicUsize>,
            turn_order: Arc<Mutex<Vec<String>>>,
            seen_thinking: Arc<Mutex<Vec<Option<ThinkingLevel>>>>,
        }

        impl InferenceMeshPort for LocalSequentialMesh {
            fn local_node_identity(&self) -> symphony_core::Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(
                &self,
            ) -> BoxFuture<'_, symphony_core::Result<Vec<ElectionCandidate>>> {
                Box::pin(async { Ok(Vec::new()) })
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, symphony_core::Result<WorkerSubtaskStep>> {
                Box::pin(async { unreachable!("no remote workers in local-only test") })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, symphony_core::Result<WorkerCompletionPayload>> {
                Box::pin(async { unreachable!("structured tool path expected") })
            }

            fn execute_on_local_conductor_with_tools_and_thinking(
                &self,
                messages: Vec<symphony_inference::AgentChatMessage>,
                _openai_tools: Vec<serde_json::Value>,
                thinking_level: Option<ThinkingLevel>,
            ) -> BoxFuture<'_, symphony_core::Result<WorkerCompletionPayload>> {
                let local_id = self.local_id.clone();
                let in_flight = Arc::clone(&self.in_flight);
                let max_in_flight = Arc::clone(&self.max_in_flight);
                let turn_order = Arc::clone(&self.turn_order);
                let seen_thinking = Arc::clone(&self.seen_thinking);
                Box::pin(async move {
                    let active = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_in_flight.fetch_max(active, Ordering::SeqCst);
                    seen_thinking.lock().unwrap().push(thinking_level);

                    let user_text = messages
                        .get(1)
                        .and_then(|m| m.content.as_deref())
                        .unwrap_or("");
                    let label = if user_text.contains("Alpha") {
                        "alpha"
                    } else {
                        "beta"
                    };
                    let is_turn_0 = messages.len() == 2;
                    turn_order
                        .lock()
                        .unwrap()
                        .push(format!("{label}:t{}", if is_turn_0 { 0 } else { 1 }));

                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);

                    let tool_calls = if is_turn_0 {
                        vec![symphony_inference::ToolCallRequest {
                            id: format!("call-{label}"),
                            name: "files".into(),
                            arguments: serde_json::json!({ "action": "list" }),
                            thought_signature: None,
                        }]
                    } else {
                        Vec::new()
                    };
                    Ok(WorkerCompletionPayload {
                        content: if is_turn_0 {
                            String::new()
                        } else {
                            format!("Done {label}")
                        },
                        tokens_generated: 16,
                        tok_per_sec: 40.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: local_id,
                        responder_display_name: "macOS".into(),
                        tool_calls,
                        prompt_tokens: Some(256),
                        prefill_ms: Some(10),
                        truncated: false,
                    })
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("ws", dir.path().display().to_string(), "main")
            .unwrap();
        let manifest = make_manifest(
            "node_local_seq",
            "macOS",
            35,
            NodeLifecycleState::IdleEligible,
            true,
        );
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalWorkspaceExecPort::new(manifest));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let turn_order = Arc::new(Mutex::new(Vec::new()));
        let seen_thinking = Arc::new(Mutex::new(Vec::new()));
        let mesh = Arc::new(LocalSequentialMesh {
            local_id: NodeId::new("node_local_seq").unwrap(),
            in_flight,
            max_in_flight: Arc::clone(&max_in_flight),
            turn_order: Arc::clone(&turn_order),
            seen_thinking: Arc::clone(&seen_thinking),
        });
        let engine = OrchestratorEngine::new(store, mesh, exec_port);

        let mk = |title: &str| SubagentTaskSpec {
            title: title.into(),
            system_prompt: "You are a reviewer.".into(),
            user_prompt: format!("Review {title}"),
            workspace: Some(ws.clone()),
            worktree_path: Some(dir.path().display().to_string()),
            allow_writes: false,
            owned_target_files: Vec::new(),
            prefer_remote_workers: false,
            base_user_prompt: None,
            attached_files: Vec::new(),
            local_context_length: Some(65_536),
            single_shot: None,
            thinking_level: Some(ThinkingLevel::Low),
        };

        let results = engine
            .delegate_subtasks(vec![mk("Alpha"), mk("Beta")])
            .await
            .unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(
            max_in_flight.load(Ordering::SeqCst),
            1,
            "local-only delegation must run 1 subtask at a time to preserve KV cache"
        );
        assert_eq!(
            *turn_order.lock().unwrap(),
            vec!["alpha:t0", "alpha:t1", "beta:t0", "beta:t1"],
            "subtask 1 must finish all turns before subtask 2 starts on single-slot local server"
        );
        assert_eq!(
            *seen_thinking.lock().unwrap(),
            vec![
                Some(ThinkingLevel::Low),
                Some(ThinkingLevel::Low),
                Some(ThinkingLevel::Low),
                Some(ThinkingLevel::Low),
            ]
        );
    }

    #[tokio::test]
    async fn subagent_runs_past_six_turns_and_enforces_duplicate_error_context_and_backstop_guards()
    {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        enum GuardMode {
            /// 8 distinct file reads then final response (9 turns total, past former cap of 6).
            EightReadsThenDone,
            /// Repeats the exact same file read forever -> duplicate breaker wraps up cleanly.
            DuplicateLoop,
            /// Calls missing files with distinct paths forever -> consecutive error breaker wraps up.
            DistinctErrors,
            /// Reports prompt_tokens exceeding 75% of 8K ctx on turn 1 -> context wrap-up fires.
            ContextCeiling,
            /// Emits distinct valid reads forever -> 24-turn safety backstop wraps up cleanly.
            SlowWanderer,
        }

        struct GuardSubagentMesh {
            local_id: NodeId,
            mode: GuardMode,
            turns: Arc<AtomicUsize>,
            last_tools_empty: Arc<Mutex<Vec<bool>>>,
            last_user_notices: Arc<Mutex<Vec<String>>>,
        }

        impl InferenceMeshPort for GuardSubagentMesh {
            fn local_node_identity(&self) -> symphony_core::Result<(NodeId, String)> {
                Ok((self.local_id.clone(), "macOS".into()))
            }

            fn list_worker_candidates(
                &self,
            ) -> BoxFuture<'_, symphony_core::Result<Vec<ElectionCandidate>>> {
                Box::pin(async { Ok(Vec::new()) })
            }

            fn execute_on_remote_worker(
                &self,
                _worker_id: NodeId,
                _task_id: Uuid,
                _lease_id: Uuid,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, symphony_core::Result<WorkerSubtaskStep>> {
                Box::pin(async { unreachable!("local only") })
            }

            fn execute_on_local_conductor(
                &self,
                _system_prompt: String,
                _user_prompt: String,
            ) -> BoxFuture<'_, symphony_core::Result<WorkerCompletionPayload>> {
                Box::pin(async { unreachable!("structured tool path") })
            }

            fn execute_on_local_conductor_with_tools(
                &self,
                messages: Vec<symphony_inference::AgentChatMessage>,
                openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'_, symphony_core::Result<WorkerCompletionPayload>> {
                let turn_idx = self.turns.fetch_add(1, Ordering::SeqCst);
                let tools_empty = openai_tools.is_empty();
                self.last_tools_empty.lock().unwrap().push(tools_empty);
                if let Some(last_msg) = messages.last() {
                    if last_msg.role == "user" {
                        if let Some(c) = last_msg.content.as_deref() {
                            if c.starts_with("[System Notice]") {
                                self.last_user_notices.lock().unwrap().push(c.to_string());
                            }
                        }
                    }
                }
                let local_id = self.local_id.clone();
                let (tool_calls, prompt_tokens, content) = if tools_empty {
                    (
                        Vec::new(),
                        Some(512),
                        format!("Wrapped up on turn {}", turn_idx + 1),
                    )
                } else {
                    match self.mode {
                        GuardMode::EightReadsThenDone => {
                            if turn_idx < 8 {
                                let start = turn_idx + 1;
                                (
                                    vec![symphony_inference::ToolCallRequest {
                                        id: format!("c-{turn_idx}"),
                                        name: "file".into(),
                                        arguments: serde_json::json!({
                                            "action": "read",
                                            "path": "big.js",
                                            "start_line": start,
                                            "end_line": start
                                        }),
                                        thought_signature: None,
                                    }],
                                    Some(512),
                                    String::new(),
                                )
                            } else {
                                (Vec::new(), Some(512), "Completed 8-turn scan.".into())
                            }
                        }
                        GuardMode::DuplicateLoop => (
                            vec![symphony_inference::ToolCallRequest {
                                id: format!("dup-{turn_idx}"),
                                name: "file".into(),
                                arguments: serde_json::json!({
                                    "action": "read",
                                    "path": "big.js",
                                    "start_line": 1,
                                    "end_line": 1
                                }),
                                thought_signature: None,
                            }],
                            Some(512),
                            String::new(),
                        ),
                        GuardMode::DistinctErrors => (
                            vec![symphony_inference::ToolCallRequest {
                                id: format!("err-{turn_idx}"),
                                name: "file".into(),
                                arguments: serde_json::json!({
                                    "action": "read",
                                    "path": format!("missing_{turn_idx}.js")
                                }),
                                thought_signature: None,
                            }],
                            Some(512),
                            String::new(),
                        ),
                        GuardMode::ContextCeiling => (
                            vec![symphony_inference::ToolCallRequest {
                                id: format!("ctx-{turn_idx}"),
                                name: "file".into(),
                                arguments: serde_json::json!({
                                    "action": "read",
                                    "path": "big.js",
                                    "start_line": turn_idx + 1,
                                    "end_line": turn_idx + 1
                                }),
                                thought_signature: None,
                            }],
                            Some(6_500),
                            String::new(),
                        ),
                        GuardMode::SlowWanderer => (
                            vec![symphony_inference::ToolCallRequest {
                                id: format!("wander-{turn_idx}"),
                                name: "file".into(),
                                arguments: serde_json::json!({
                                    "action": "read",
                                    "path": "big.js",
                                    "start_line": turn_idx + 1,
                                    "end_line": turn_idx + 1
                                }),
                                thought_signature: None,
                            }],
                            Some(512),
                            String::new(),
                        ),
                    }
                };

                Box::pin(async move {
                    Ok(WorkerCompletionPayload {
                        content,
                        tokens_generated: 16,
                        tok_per_sec: 45.0,
                        model_id: "qwen4-35b".into(),
                        responder_node_id: local_id,
                        responder_display_name: "macOS".into(),
                        tool_calls,
                        prompt_tokens,
                        prefill_ms: Some(10),
                        truncated: false,
                    })
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let lines = (1..=40)
            .map(|i| format!("const line_{i} = {i};"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(dir.path().join("big.js"), lines).unwrap();
        let store = SymphonyStore::open_in_memory().unwrap();
        let ws = store
            .register_workspace("ws", dir.path().display().to_string(), "main")
            .unwrap();
        let manifest = make_manifest(
            "node_guard_test",
            "macOS",
            35,
            NodeLifecycleState::IdleEligible,
            true,
        );
        let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalWorkspaceExecPort::new(manifest));

        let run_case = |mode: GuardMode, local_ctx: u32| {
            let store = store.clone();
            let ws = ws.clone();
            let exec_port = Arc::clone(&exec_port);
            let wt = dir.path().display().to_string();
            async move {
                let turns = Arc::new(AtomicUsize::new(0));
                let last_tools_empty = Arc::new(Mutex::new(Vec::new()));
                let last_user_notices = Arc::new(Mutex::new(Vec::new()));
                let mesh = Arc::new(GuardSubagentMesh {
                    local_id: NodeId::new("node_guard_test").unwrap(),
                    mode,
                    turns: Arc::clone(&turns),
                    last_tools_empty: Arc::clone(&last_tools_empty),
                    last_user_notices: Arc::clone(&last_user_notices),
                });
                let engine = OrchestratorEngine::new(store, mesh, exec_port);
                let res = engine
                    .delegate_subtasks(vec![SubagentTaskSpec {
                        title: "Guard case".into(),
                        system_prompt: "You are a reviewer.".into(),
                        user_prompt: "Inspect big.js.".into(),
                        workspace: Some(ws),
                        worktree_path: Some(wt),
                        allow_writes: false,
                        owned_target_files: Vec::new(),
                        prefer_remote_workers: false,
                        base_user_prompt: None,
                        attached_files: Vec::new(),
                        local_context_length: Some(local_ctx),
                        single_shot: None,
                        thinking_level: None,
                    }])
                    .await
                    .unwrap();
                let tools_empty = last_tools_empty.lock().unwrap().clone();
                let notices = last_user_notices.lock().unwrap().clone();
                (
                    res[0].clone(),
                    turns.load(Ordering::SeqCst),
                    tools_empty,
                    notices,
                )
            }
        };

        // 1. Runs cleanly past former 6-turn limit (8 reads + final answer = 9 turns).
        let (res, turns, tools_empty, notices) =
            run_case(GuardMode::EightReadsThenDone, 65_536).await;
        assert_eq!(turns, 9);
        assert_eq!(res.content, "Completed 8-turn scan.");
        assert!(notices.is_empty());
        assert!(tools_empty.iter().all(|&empty| !empty));

        // 2. Duplicate breaker: turn 1 (first seen) + turns 2,3,4 (3 consecutive duplicates) + turn 5 wrap-up.
        let (res, turns, tools_empty, notices) = run_case(GuardMode::DuplicateLoop, 65_536).await;
        assert_eq!(turns, 5);
        assert_eq!(res.content, "Wrapped up on turn 5");
        assert_eq!(tools_empty.last(), Some(&true));
        assert!(notices
            .iter()
            .any(|n| n.contains("repeated identical tool calls")));

        // 3. Consecutive error breaker: turns 1,2,3 error + turn 4 wrap-up.
        let (res, turns, tools_empty, notices) = run_case(GuardMode::DistinctErrors, 65_536).await;
        assert_eq!(turns, 4);
        assert_eq!(res.content, "Wrapped up on turn 4");
        assert_eq!(tools_empty.last(), Some(&true));
        assert!(notices
            .iter()
            .any(|n| n.contains("Tool calls failed across consecutive turns")));

        // 4. Context budget wrap-up on 8K context (75% ceiling = 6,144; turn 1 reports 6,500 -> turn 2 wrap-up).
        let (res, turns, tools_empty, notices) = run_case(GuardMode::ContextCeiling, 8_192).await;
        assert_eq!(turns, 2);
        assert_eq!(res.content, "Wrapped up on turn 2");
        assert_eq!(tools_empty.last(), Some(&true));
        assert!(notices.iter().any(|n| n.contains("Context budget reached")));

        // 5. High backstop ceiling of 24: 23 unique read turns + 1 tool-free wrap-up turn = 24 total turns.
        let (res, turns, tools_empty, notices) = run_case(GuardMode::SlowWanderer, 65_536).await;
        assert_eq!(turns, 24);
        assert_eq!(res.content, "Wrapped up on turn 24");
        assert_eq!(tools_empty.last(), Some(&true));
        assert!(notices
            .iter()
            .any(|n| n.contains("safety turn ceiling reached")));
    }
}
