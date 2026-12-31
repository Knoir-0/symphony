mod local_exec;

pub use local_exec::LocalWorkspaceExecPort;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use symphony_core::domain::{NodeId, RegisteredWorkspace};
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::{
    ApplyChangesResult, ToolExecutionOutput, WorkspaceFileContent, WorkspaceSnapshot,
};

use crate::agent_loop::{MeshDeviceStatus, MeshStatusPort, MeshStatusReport};
use crate::ElectionCandidate;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Port implemented by `symphony-mesh` for inspecting local node identity and LAN peer candidates.
pub trait InferenceMeshPort: Send + Sync {
    fn local_node_identity(&self) -> Result<(NodeId, String)>;
    fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>>;
}

/// Port implemented by `symphony-mesh` / `symphony-exec` for executing scoped workspace
/// inspection & tool operations either on the local `code_exec` dev host or over mTLS 1.3 on the workspace's `owner_node_id`.
pub trait WorkspaceExecPort: Send + Sync {
    fn snapshot_files(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
    ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "snapshot_files is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    fn read_files(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
        _paths: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "read_files is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    fn apply_coder_output(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
        _raw_output: String,
    ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "apply_coder_output is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    /// Executes a named built-in agent tool (`files`, `file`, `web`, etc.)
    /// inside the workspace.
    fn execute_tool(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
        tool_name: String,
        _arguments: serde_json::Value,
    ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
        Box::pin(async move {
            Ok(ToolExecutionOutput::err(
                tool_name,
                "execute_tool is not implemented on this WorkspaceExecPort",
                0,
            ))
        })
    }

    /// Lists hidden scratch snapshot names saved in the internal checkpoint store for this session.
    fn list_scratch_snapshots(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
    ) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// Mesh Orchestrator Engine providing fleet status inspection.
#[derive(Clone)]
pub struct OrchestratorEngine {
    store: SymphonyStore,
    mesh_port: Arc<dyn InferenceMeshPort>,
}

impl OrchestratorEngine {
    pub fn new(store: SymphonyStore, mesh_port: Arc<dyn InferenceMeshPort>) -> Self {
        Self { store, mesh_port }
    }

    pub fn store(&self) -> &SymphonyStore {
        &self.store
    }
}

impl MeshStatusPort for OrchestratorEngine {
    fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
        Box::pin(async move {
            let (local_id, local_name) = self.mesh_port.local_node_identity()?;
            let candidates = self.mesh_port.list_worker_candidates().await?;

            let mut by_node: BTreeMap<String, MeshDeviceStatus> = BTreeMap::new();
            for cand in candidates {
                let node_key = cand.manifest.node_id.to_string();
                let available = cand.manifest.compute.share_enabled
                    && cand
                        .manifest
                        .has_capability(symphony_core::domain::NodeCapability::Inference)
                    && cand.manifest.state.is_available_for_work()
                    && !matches!(
                        cand.manifest.power.thermal,
                        symphony_core::domain::ThermalStatus::Serious
                            | symphony_core::domain::ThermalStatus::Critical
                    )
                    && (cand.manifest.compute.loaded_model.is_some() || cand.has_cached_models);

                by_node.insert(
                    node_key.clone(),
                    MeshDeviceStatus {
                        node_id: node_key,
                        display_name: cand.manifest.display_name,
                        online: true,
                        platform: Some(cand.platform),
                        state: Some(cand.manifest.state),
                        share_enabled: cand.manifest.compute.share_enabled,
                        available_for_work: available,
                        capabilities: cand.manifest.capabilities,
                        loaded_model: cand.manifest.compute.loaded_model,
                        has_cached_models: cand.has_cached_models,
                        param_billions: cand.manifest.compute.param_billions,
                        context_length: cand.manifest.compute.context_length,
                        bench_tok_per_sec: cand.manifest.compute.bench_tok_per_sec,
                        free_mem_mb: cand.manifest.compute.free_mem_mb,
                        on_ac: Some(cand.manifest.power.on_ac),
                        battery_pct: Some(cand.manifest.power.battery_pct),
                        thermal: Some(cand.manifest.power.thermal),
                        peak_silicon_temp_c: cand.manifest.power.peak_silicon_temp_c(),
                        battery_temp_c: cand.manifest.power.battery_temp_c,
                    },
                );
            }

            if let Ok(paired_peers) = self.store.list_peers() {
                for peer in paired_peers {
                    let node_key = peer.node_id.to_string();
                    if peer.node_id == local_id || by_node.contains_key(&node_key) {
                        continue;
                    }
                    by_node.insert(
                        node_key.clone(),
                        MeshDeviceStatus {
                            node_id: node_key,
                            display_name: peer.display_name,
                            online: false,
                            platform: None,
                            state: None,
                            share_enabled: false,
                            available_for_work: false,
                            capabilities: Vec::new(),
                            loaded_model: None,
                            has_cached_models: false,
                            param_billions: 0,
                            context_length: 0,
                            bench_tok_per_sec: 0.0,
                            free_mem_mb: 0,
                            on_ac: None,
                            battery_pct: None,
                            thermal: None,
                            peak_silicon_temp_c: None,
                            battery_temp_c: None,
                        },
                    );
                }
            }

            Ok(MeshStatusReport {
                local_node_id: local_id.to_string(),
                local_display_name: local_name,
                devices: by_node.into_values().collect(),
            })
        })
    }

    fn local_node_identity(&self) -> Option<(String, String)> {
        self.mesh_port
            .local_node_identity()
            .ok()
            .map(|(id, name)| (id.to_string(), name))
    }
}
