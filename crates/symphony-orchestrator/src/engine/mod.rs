mod delegation;
mod local_exec;
mod scheduling;

pub use local_exec::LocalWorkspaceExecPort;

use delegation::SubagentProgressCtx;

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{NodeId, RegisteredWorkspace};
use symphony_core::protocol::YieldEvent;
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::{
    ApplyChangesResult, ToolExecutionOutput, WorkspaceFileContent, WorkspaceSnapshot,
};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use uuid::Uuid;

use crate::ElectionCandidate;
use symphony_inference::{AgentChatMessage, ToolCallRequest};
use symphony_skills::McpClientManager;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Live summary of an in-flight worker delegation surfaced in Mission Control (`PLAN.md` §8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveDelegationView {
    pub goal_id: Uuid,
    pub goal_title: String,
    pub task_id: Uuid,
    pub task_title: String,
    pub worker_node_id: String,
    pub worker_display_name: String,
    pub is_remote_worker: bool,
    pub yield_handoffs: u32,
    pub started_at: DateTime<Utc>,
}

/// Output payload returned by a worker or local Conductor LLM completion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerCompletionPayload {
    pub content: String,
    pub tokens_generated: u32,
    pub tok_per_sec: f32,
    pub model_id: String,
    pub responder_node_id: NodeId,
    pub responder_display_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_ms: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
}

/// Outcome of dispatching a single attempt of a preemptible subtask to an idle worker.
#[derive(Debug, Clone)]
pub enum WorkerSubtaskStep {
    Completed(WorkerCompletionPayload),
    Yielded(YieldEvent),
}

/// Port implemented by `symphony-mesh` for routing inference subtasks to idle LAN workers & Conductor.
pub trait InferenceMeshPort: Send + Sync {
    fn local_node_identity(&self) -> Result<(NodeId, String)>;
    fn list_worker_candidates(&self) -> BoxFuture<'_, Result<Vec<ElectionCandidate>>>;
    fn execute_on_remote_worker(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        system_prompt: String,
        user_prompt: String,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>>;
    fn execute_on_local_conductor(
        &self,
        system_prompt: String,
        user_prompt: String,
    ) -> BoxFuture<'_, Result<WorkerCompletionPayload>>;

    /// Structured multi-turn + OpenAI tool-schema execution on a remote idle worker.
    /// Defaults to flattening `messages` into `execute_on_remote_worker` for mock/legacy adapters.
    fn execute_on_remote_worker_with_tools(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        messages: Vec<AgentChatMessage>,
        _openai_tools: Vec<serde_json::Value>,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
        let (sys, transcript) = flatten_agent_messages(&messages);
        self.execute_on_remote_worker(worker_id, task_id, lease_id, sys, transcript)
    }

    /// Variant of [`Self::execute_on_remote_worker_with_tools`] that reports throttled live
    /// token counts while a remote worker is streaming its reply.
    fn execute_on_remote_worker_with_tools_streaming(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
        _on_token_progress: Option<Arc<dyn Fn(u32) + Send + Sync>>,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
        self.execute_on_remote_worker_with_tools(
            worker_id,
            task_id,
            lease_id,
            messages,
            openai_tools,
        )
    }

    /// Variant of [`Self::execute_on_remote_worker`] carrying an optional parent `thinking_level`.
    fn execute_on_remote_worker_with_thinking(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        system_prompt: String,
        user_prompt: String,
        _thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
        self.execute_on_remote_worker(worker_id, task_id, lease_id, system_prompt, user_prompt)
    }

    /// Variant of [`Self::execute_on_local_conductor`] carrying an optional parent `thinking_level`.
    fn execute_on_local_conductor_with_thinking(
        &self,
        system_prompt: String,
        user_prompt: String,
        _thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
        self.execute_on_local_conductor(system_prompt, user_prompt)
    }

    /// Variant of [`Self::execute_on_remote_worker_with_tools_streaming`] carrying an optional
    /// parent `thinking_level` (honored on desktop workers while small edge peers keep their caps).
    #[allow(clippy::too_many_arguments)]
    fn execute_on_remote_worker_with_tools_streaming_with_thinking(
        &self,
        worker_id: NodeId,
        task_id: Uuid,
        lease_id: Uuid,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
        on_token_progress: Option<Arc<dyn Fn(u32) + Send + Sync>>,
        _thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    ) -> BoxFuture<'_, Result<WorkerSubtaskStep>> {
        self.execute_on_remote_worker_with_tools_streaming(
            worker_id,
            task_id,
            lease_id,
            messages,
            openai_tools,
            on_token_progress,
        )
    }

    /// Structured multi-turn + OpenAI tool-schema execution on the local Conductor.
    /// Defaults to flattening `messages` into `execute_on_local_conductor` for mock/legacy adapters.
    fn execute_on_local_conductor_with_tools(
        &self,
        messages: Vec<AgentChatMessage>,
        _openai_tools: Vec<serde_json::Value>,
    ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
        let (sys, transcript) = flatten_agent_messages(&messages);
        self.execute_on_local_conductor(sys, transcript)
    }

    /// Variant of [`Self::execute_on_local_conductor_with_tools`] carrying an optional parent
    /// `thinking_level` so local subagents inherit the session/automation thinking budget.
    fn execute_on_local_conductor_with_tools_and_thinking(
        &self,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
        _thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    ) -> BoxFuture<'_, Result<WorkerCompletionPayload>> {
        self.execute_on_local_conductor_with_tools(messages, openai_tools)
    }
}

pub(super) fn flatten_agent_messages(messages: &[AgentChatMessage]) -> (String, String) {
    let sys = messages
        .iter()
        .find(|m| m.role == "system")
        .and_then(|m| m.content.clone())
        .unwrap_or_default();

    let mut transcript = String::new();
    for m in messages.iter().filter(|m| m.role != "system") {
        let body = m.content.as_deref().unwrap_or("");
        match m.role.as_str() {
            "user" => {
                if !transcript.is_empty() {
                    transcript.push_str("\n\n");
                }
                transcript.push_str(body);
            }
            "assistant" => {
                transcript.push_str("\n\n[Assistant]\n");
                transcript.push_str(body);
            }
            "tool" => {
                let cid = m.tool_call_id.as_deref().unwrap_or("tool");
                transcript.push_str(&format!("\n\n[Tool Result `{cid}`]\n{body}"));
            }
            _ => {}
        }
    }
    (sys, transcript)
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

/// Wraps a `WorkspaceExecPort` with a per-worktree async mutex that serializes mutating tool
/// invocations across parallel Coder wave tasks while allowing read-only tools to run concurrently.
pub(super) struct WorktreeWriteLockExecPort {
    pub(super) inner: Arc<dyn WorkspaceExecPort>,
    write_lock: Arc<AsyncMutex<()>>,
}

impl WorktreeWriteLockExecPort {
    fn is_mutating_tool(tool_name: &str, arguments: &serde_json::Value) -> bool {
        let (canon_name, canon_args) =
            symphony_skills::normalize_legacy_tool_call(tool_name, arguments);
        match canon_name.as_str() {
            "file" => !matches!(
                canon_args.get("action").and_then(serde_json::Value::as_str),
                Some("read")
            ),
            _ => false,
        }
    }
}

impl WorkspaceExecPort for WorktreeWriteLockExecPort {
    fn snapshot_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
    ) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
        self.inner.snapshot_files(workspace, worktree_path)
    }

    fn read_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        paths: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
        self.inner.read_files(workspace, worktree_path, paths)
    }

    fn apply_coder_output(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        raw_output: String,
    ) -> BoxFuture<'_, Result<ApplyChangesResult>> {
        self.inner
            .apply_coder_output(workspace, worktree_path, raw_output)
    }

    fn execute_tool(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        tool_name: String,
        arguments: serde_json::Value,
    ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
        let inner = Arc::clone(&self.inner);
        let lock = Arc::clone(&self.write_lock);
        Box::pin(async move {
            if Self::is_mutating_tool(&tool_name, &arguments) {
                let _guard = lock.lock().await;
                inner
                    .execute_tool(workspace, worktree_path, tool_name, arguments)
                    .await
            } else {
                inner
                    .execute_tool(workspace, worktree_path, tool_name, arguments)
                    .await
            }
        })
    }

    fn list_scratch_snapshots(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
    ) -> BoxFuture<'_, Result<Vec<String>>> {
        self.inner.list_scratch_snapshots(workspace, worktree_path)
    }
}

pub(super) const MAX_WORKER_HANDOFFS_PER_TASK: usize = 4;
pub(super) const DEFAULT_MAX_SLOTS_PER_WORKER: usize = 1;
pub(super) const SUBAGENT_MAX_BACKSTOP_TURNS: usize = 24;
pub(super) const SUBAGENT_MAX_CONSECUTIVE_DUPLICATE_TURNS: usize = 3;
pub(super) const SUBAGENT_MAX_CONSECUTIVE_ERROR_TURNS: usize = 3;
pub(super) const SUBAGENT_FALLBACK_PROMPT_TOKEN_CEILING: usize = 24_000;
pub(super) const MAX_SUBAGENT_TOOL_CALLS_PER_TURN: usize = 6;
pub(super) const SUBAGENT_TOOL_RESULT_MAX_CHARS: usize = 16_000;
pub(super) const SUBAGENT_READ_ONLY_TOOLS: &[&str] = &["file", "files"];
pub(super) const SUBAGENT_SCOPED_WRITE_TOOLS: &[&str] = &["file"];

/// RAII guard that releases an in-flight worker slot when a subtask turn finishes, yields, or errors.
pub(super) struct WorkerSlotGuard {
    slots: Arc<StdMutex<HashMap<NodeId, usize>>>,
    slot_released: Arc<Notify>,
    worker_id: NodeId,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slots.lock() {
            if let Some(count) = guard.get_mut(&self.worker_id) {
                if *count <= 1 {
                    guard.remove(&self.worker_id);
                } else {
                    *count -= 1;
                }
            }
        }
        self.slot_released.notify_waiters();
    }
}

/// Multi-Agent Orchestrator Engine for subagent delegation across the mesh.
#[derive(Clone)]
pub struct OrchestratorEngine {
    store: SymphonyStore,
    mesh_port: Arc<dyn InferenceMeshPort>,
    exec_port: Arc<dyn WorkspaceExecPort>,
    global_skills_dir: Option<std::path::PathBuf>,
    mcp_manager: Option<McpClientManager>,
    active_delegations: Arc<RwLock<BTreeMap<Uuid, ActiveDelegationView>>>,
    /// Per-worker in-flight concurrency counter preventing parallel subagent batches from piling onto one peer.
    in_flight_slots: Arc<StdMutex<HashMap<NodeId, usize>>>,
    slot_released: Arc<Notify>,
    max_slots_per_worker: usize,
    /// Sticky worker affinity per subagent task so multi-turn ReAct loops reuse KV cache on the same peer.
    task_worker_affinity: Arc<RwLock<HashMap<Uuid, NodeId>>>,
}

impl OrchestratorEngine {
    pub fn new(
        store: SymphonyStore,
        mesh_port: Arc<dyn InferenceMeshPort>,
        exec_port: Arc<dyn WorkspaceExecPort>,
    ) -> Self {
        Self {
            store,
            mesh_port,
            exec_port,
            global_skills_dir: None,
            mcp_manager: None,
            active_delegations: Arc::new(RwLock::new(BTreeMap::new())),
            in_flight_slots: Arc::new(StdMutex::new(HashMap::new())),
            slot_released: Arc::new(Notify::new()),
            max_slots_per_worker: DEFAULT_MAX_SLOTS_PER_WORKER,
            task_worker_affinity: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_max_slots_per_worker(mut self, max_slots: usize) -> Self {
        self.max_slots_per_worker = max_slots.max(1);
        self
    }

    pub fn with_global_skills_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.global_skills_dir = Some(dir);
        self
    }

    pub fn with_mcp_manager(mut self, mcp: McpClientManager) -> Self {
        self.mcp_manager = Some(mcp);
        self
    }

    pub fn store(&self) -> &SymphonyStore {
        &self.store
    }

    /// Returns all currently executing subtask delegations.
    pub fn list_active_delegations(&self) -> Vec<ActiveDelegationView> {
        self.active_delegations
            .read()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }
}
