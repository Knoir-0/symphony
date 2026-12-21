mod delegation;
mod local_exec;
mod pipeline;
mod scheduling;

pub use local_exec::LocalWorkspaceExecPort;

use delegation::SubagentProgressCtx;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    AgentRole, GoalDetailBundle, GoalStatus, MessageRole, NodeId, RegisteredWorkspace,
};
use symphony_core::protocol::YieldEvent;
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::{
    ApplyChangesResult, DiscardWorktreeResult, MergeWorktreeResult, ToolExecutionOutput,
    VerificationReport, WorkspaceFileContent, WorkspaceSnapshot, WorktreeDiffSummary,
    WorktreeProvisionResult,
};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tracing::warn;
use uuid::Uuid;

use crate::ElectionCandidate;
use symphony_inference::{AgentChatMessage, ToolCallRequest};
use symphony_skills::McpClientManager;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Request to create and execute (or queue) an autonomous multi-agent coding goal (`PLAN.md` §6.2 & §8.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitCodingGoalRequest {
    pub workspace_id: Uuid,
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub test_command_override: Option<String>,
    /// When `true`, leaves the goal in `GoalStatus::Queued` until overnight queue execution starts.
    #[serde(default)]
    pub queue_only: bool,
}

/// Request to run an incremental revision cycle inside an existing goal's isolated git worktree (`PLAN.md` §8.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestGoalRevision {
    pub goal_id: Uuid,
    pub revision_prompt: String,
    #[serde(default)]
    pub test_command_override: Option<String>,
}

/// Live summary of an in-flight worker delegation surfaced in Mission Control (`PLAN.md` §8.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveDelegationView {
    pub goal_id: Uuid,
    pub goal_title: String,
    pub task_id: Uuid,
    pub task_title: String,
    pub role: AgentRole,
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

    fn on_goal_bundle_updated(&self, bundle: GoalDetailBundle) -> BoxFuture<'_, ()>;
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

/// Port implemented by `symphony-mesh` / `symphony-exec` for executing isolated git worktree & verification
/// operations either on the local `code_exec` dev host or over mTLS 1.3 on the workspace's `owner_node_id`.
pub trait WorkspaceExecPort: Send + Sync {
    fn provision_worktree(
        &self,
        _workspace: RegisteredWorkspace,
        _goal_id: Uuid,
    ) -> BoxFuture<'_, Result<WorktreeProvisionResult>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "provision_worktree is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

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

    fn run_verification(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
        _command_override: Option<String>,
    ) -> BoxFuture<'_, Result<VerificationReport>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "run_verification is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    fn capture_diff_and_checkpoint(
        &self,
        _workspace: RegisteredWorkspace,
        _worktree_path: String,
        _commit_message: String,
    ) -> BoxFuture<'_, Result<WorktreeDiffSummary>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "capture_diff_and_checkpoint is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    fn merge_worktree(
        &self,
        _workspace: RegisteredWorkspace,
        _goal_id: Uuid,
        _commit_title: String,
    ) -> BoxFuture<'_, Result<MergeWorktreeResult>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "merge_worktree is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    fn discard_worktree(
        &self,
        _workspace: RegisteredWorkspace,
        _goal_id: Uuid,
    ) -> BoxFuture<'_, Result<DiscardWorktreeResult>> {
        Box::pin(async {
            Err(SymphonyError::Exec(
                "discard_worktree is not implemented on this WorkspaceExecPort".into(),
            ))
        })
    }

    /// Executes a named built-in agent tool (`grep_search`, `read_file`, `edit_file`, `run_shell`,
    /// `git_*`, `web_search`, `fetch_url`, etc.) inside the goal's confined worktree.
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
            "run_shell" => true,
            "file" => !matches!(
                canon_args.get("action").and_then(serde_json::Value::as_str),
                Some("read")
            ),
            "git" => matches!(
                canon_args.get("action").and_then(serde_json::Value::as_str),
                Some("commit" | "push" | "create_pr")
            ),
            _ => false,
        }
    }
}

impl WorkspaceExecPort for WorktreeWriteLockExecPort {
    fn provision_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<WorktreeProvisionResult>> {
        self.inner.provision_worktree(workspace, goal_id)
    }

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

    fn run_verification(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        command_override: Option<String>,
    ) -> BoxFuture<'_, Result<VerificationReport>> {
        self.inner
            .run_verification(workspace, worktree_path, command_override)
    }

    fn capture_diff_and_checkpoint(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        commit_message: String,
    ) -> BoxFuture<'_, Result<WorktreeDiffSummary>> {
        self.inner
            .capture_diff_and_checkpoint(workspace, worktree_path, commit_message)
    }

    fn merge_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
        commit_title: String,
    ) -> BoxFuture<'_, Result<MergeWorktreeResult>> {
        self.inner.merge_worktree(workspace, goal_id, commit_title)
    }

    fn discard_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<DiscardWorktreeResult>> {
        self.inner.discard_worktree(workspace, goal_id)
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
}

pub(super) const DEFAULT_LEASE_TTL_SECS: i64 = 180;
pub(super) const MAX_WORKER_HANDOFFS_PER_TASK: usize = 4;
pub(super) const DEFAULT_MAX_SLOTS_PER_WORKER: usize = 1;
pub(super) const MAX_SUBAGENT_TOOL_TURNS: usize = 6;
pub(super) const MAX_SUBAGENT_TOOL_CALLS_PER_TURN: usize = 6;
pub(super) const SUBAGENT_TOOL_RESULT_MAX_CHARS: usize = 16_000;
pub(super) const SUBAGENT_READ_ONLY_TOOLS: &[&str] =
    &["file", "git", "grep_search", "list_dir", "find_files"];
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

/// Multi-Agent Orchestrator Engine (`PLAN.md` §6 & §9 Phase 4).
#[derive(Clone)]
pub struct OrchestratorEngine {
    store: SymphonyStore,
    mesh_port: Arc<dyn InferenceMeshPort>,
    exec_port: Arc<dyn WorkspaceExecPort>,
    global_skills_dir: Option<std::path::PathBuf>,
    mcp_manager: Option<McpClientManager>,
    active_delegations: Arc<RwLock<BTreeMap<Uuid, ActiveDelegationView>>>,
    running_goals: Arc<RwLock<HashSet<Uuid>>>,
    goal_overrides: Arc<RwLock<BTreeMap<Uuid, String>>>,
    queue_runner_lock: Arc<AsyncMutex<()>>,
    /// Per-worker in-flight concurrency counter preventing parallel DAG waves from piling onto one peer.
    in_flight_slots: Arc<StdMutex<HashMap<NodeId, usize>>>,
    slot_released: Arc<Notify>,
    max_slots_per_worker: usize,
    /// Sticky worker affinity per `TaskNode` so multi-turn ReAct loops reuse KV cache on the same peer.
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
            running_goals: Arc::new(RwLock::new(HashSet::new())),
            goal_overrides: Arc::new(RwLock::new(BTreeMap::new())),
            queue_runner_lock: Arc::new(AsyncMutex::new(())),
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

    pub fn is_goal_running(&self, goal_id: Uuid) -> bool {
        self.running_goals
            .read()
            .map(|g| g.contains(&goal_id))
            .unwrap_or(false)
    }

    /// Returns all currently executing subtask delegations for Mission Control's Live Delegation Bar (`PLAN.md` §8.1).
    pub fn list_active_delegations(&self) -> Vec<ActiveDelegationView> {
        self.active_delegations
            .read()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Creates a new autonomous coding goal on `req.workspace_id` and immediately starts background orchestration
    /// (unless `req.queue_only == true` for overnight queuing).
    pub async fn submit_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> Result<GoalDetailBundle> {
        let title = req.title.trim().to_string();
        let prompt = req.prompt.trim().to_string();
        if title.is_empty() || prompt.is_empty() {
            return Err(SymphonyError::Validation(
                "goal title and prompt cannot be empty".into(),
            ));
        }

        let ws = self.store.get_workspace(req.workspace_id)?.ok_or_else(|| {
            SymphonyError::NotFound(format!("registered workspace {}", req.workspace_id))
        })?;

        let (conductor_id, _) = self.mesh_port.local_node_identity()?;
        let goal =
            self.store
                .create_goal(Some(ws.id), &title, &prompt, Some(conductor_id.clone()))?;

        self.store.append_message(
            goal.id,
            None,
            MessageRole::User,
            Some(conductor_id),
            &prompt,
        )?;

        if let Some(cmd) = req
            .test_command_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            if let Ok(mut g) = self.goal_overrides.write() {
                g.insert(goal.id, cmd);
            }
        }

        let bundle = self
            .store
            .get_goal_bundle(goal.id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {}", goal.id)))?;
        self.mesh_port.on_goal_bundle_updated(bundle.clone()).await;

        if !req.queue_only {
            self.spawn_goal_execution(goal.id);
        }

        Ok(bundle)
    }

    /// Starts executing any `Queued` goals sequentially/asynchronously (used by "Run Queued Goals" & failover recovery).
    pub async fn start_queued_goals(&self) -> Result<usize> {
        let _guard = self.queue_runner_lock.lock().await;
        let _ = self.store.reclaim_expired_leases(Utc::now());
        let goals = self.store.list_coding_goals()?;
        let mut launched = 0usize;
        for g in goals {
            if g.status == GoalStatus::Queued {
                self.spawn_goal_execution(g.id);
                launched += 1;
            }
        }
        Ok(launched)
    }

    /// Runs a Goal to completion synchronously (handy for deterministic E2E tests and CLI workflows).
    pub async fn execute_goal_blocking(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        self.drive_goal_pipeline(goal_id).await?;
        self.store
            .get_goal_bundle(goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {goal_id}")))
    }

    pub fn spawn_goal_execution(&self, goal_id: Uuid) {
        {
            let Ok(mut running) = self.running_goals.write() else {
                return;
            };
            if !running.insert(goal_id) {
                return;
            }
        }

        let engine = self.clone();
        tokio::spawn(async move {
            if let Err(err) = engine.drive_goal_pipeline(goal_id).await {
                warn!(goal_id = %goal_id, error = %err, "autonomous goal pipeline failed");
                let _ = engine.store.update_goal_status(goal_id, GoalStatus::Failed);
                let _ = engine.store.append_message(
                    goal_id,
                    None,
                    MessageRole::System,
                    None,
                    format!("Orchestration failed: {err}"),
                );
                if let Ok(Some(bundle)) = engine.store.get_goal_bundle(goal_id) {
                    engine.mesh_port.on_goal_bundle_updated(bundle).await;
                }
            }
            if let Ok(mut running) = engine.running_goals.write() {
                running.remove(&goal_id);
            }
        });
    }

    /// Requests an iterative code revision inside the goal's existing isolated git worktree (`PLAN.md` §8.4).
    pub async fn request_revision(&self, req: RequestGoalRevision) -> Result<GoalDetailBundle> {
        let feedback = req.revision_prompt.trim().to_string();
        if feedback.is_empty() {
            return Err(SymphonyError::Validation(
                "revision prompt cannot be empty".into(),
            ));
        }

        let goal = self
            .store
            .get_goal(req.goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {}", req.goal_id)))?;

        if matches!(goal.status, GoalStatus::Merged | GoalStatus::Discarded) {
            return Err(SymphonyError::Validation(format!(
                "cannot request revision on a {:?} goal",
                goal.status
            )));
        }

        let combined_prompt = format!("{}\n\n--- Revision Request ---\n{}", goal.prompt, feedback);
        self.store.update_goal_prompt(goal.id, &combined_prompt)?;
        self.store
            .update_goal_status(goal.id, GoalStatus::Planning)?;

        let (local_id, _) = self.mesh_port.local_node_identity()?;
        self.store.append_message(
            goal.id,
            None,
            MessageRole::User,
            Some(local_id),
            format!("Revision requested: {feedback}"),
        )?;

        if let Some(cmd) = req
            .test_command_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            if let Ok(mut g) = self.goal_overrides.write() {
                g.insert(goal.id, cmd);
            }
        }

        self.spawn_goal_execution(goal.id);
        self.store
            .get_goal_bundle(goal.id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {}", goal.id)))
    }

    /// Approves a `ReadyForReview` goal, merges its isolated git worktree branch into `default_branch`,
    /// removes the worktree, and marks the goal `GoalStatus::Merged` (`PLAN.md` §6.4 & §8.4).
    pub async fn approve_and_merge(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        let goal = self
            .store
            .get_goal(goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {goal_id}")))?;
        let ws_id = goal.workspace_id.ok_or_else(|| {
            SymphonyError::Validation("goal has no associated git workspace".into())
        })?;
        let ws = self
            .store
            .get_workspace(ws_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("workspace {ws_id}")))?;

        let merge_res = self
            .exec_port
            .merge_worktree(ws, goal.id, goal.title.clone())
            .await?;

        self.store.update_goal_status(goal.id, GoalStatus::Merged)?;
        self.store
            .set_goal_worktree(goal.id, None, Some(&merge_res.merged_branch))?;
        self.store.append_message(
            goal.id,
            None,
            MessageRole::System,
            None,
            format!(
                "Approved & merged branch `{}` into `{}` (commit `{}`). Isolated worktree cleaned up.",
                merge_res.merged_branch,
                merge_res.target_branch,
                &merge_res.merge_commit[..merge_res.merge_commit.len().min(12)]
            ),
        )?;

        let bundle = self
            .store
            .get_goal_bundle(goal.id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {goal_id}")))?;
        self.mesh_port.on_goal_bundle_updated(bundle.clone()).await;
        Ok(bundle)
    }

    /// Discards a goal's isolated git worktree and deletes its temporary branch without touching `main` (`PLAN.md` §8.4).
    pub async fn discard_goal_worktree(&self, goal_id: Uuid) -> Result<GoalDetailBundle> {
        let goal = self
            .store
            .get_goal(goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {goal_id}")))?;
        if let Some(ws_id) = goal.workspace_id {
            if let Some(ws) = self.store.get_workspace(ws_id)? {
                let _ = self.exec_port.discard_worktree(ws, goal.id).await?;
            }
        }

        self.store
            .update_goal_status(goal.id, GoalStatus::Discarded)?;
        self.store.set_goal_worktree(goal.id, None, None)?;
        self.store.append_message(
            goal.id,
            None,
            MessageRole::System,
            None,
            "Discarded isolated git worktree and deleted temporary goal branch.",
        )?;

        let bundle = self
            .store
            .get_goal_bundle(goal.id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {goal_id}")))?;
        self.mesh_port.on_goal_bundle_updated(bundle.clone()).await;
        Ok(bundle)
    }

    pub(super) async fn publish_bundle(&self, goal_id: Uuid) {
        if let Ok(Some(bundle)) = self.store.get_goal_bundle(goal_id) {
            self.mesh_port.on_goal_bundle_updated(bundle).await;
        }
    }

    pub(super) fn register_active_delegation(&self, view: ActiveDelegationView) {
        if let Ok(mut guard) = self.active_delegations.write() {
            guard.insert(view.task_id, view);
        }
    }

    pub(super) fn clear_active_delegation(&self, task_id: Uuid) {
        if let Ok(mut guard) = self.active_delegations.write() {
            guard.remove(&task_id);
        }
    }
}
