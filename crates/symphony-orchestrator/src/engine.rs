use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{
    AgentRole, ArtifactKind, Goal, GoalDetailBundle, GoalStatus, MessageRole, NodeId,
    RegisteredWorkspace, TaskNode, TaskStatus,
};
use symphony_core::protocol::YieldEvent;
use symphony_core::{Result, SymphonyError, SymphonyStore};
use symphony_exec::{
    ApplyChangesResult, DiscardWorktreeResult, MergeWorktreeResult, ToolExecutionOutput,
    VerificationReport, WorkspaceFileContent, WorkspaceSnapshot, WorktreeDiffSummary,
    WorktreeProvisionResult,
};
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::agent_loop::{
    normalize_rel_path, run_agent_loop, strip_think_blocks, AgentLlmPort, AgentLoopConfig,
    AgentLoopEvent, MeshDeviceStatus, MeshStatusReport, SubagentDelegationPort,
    SubagentProgressUpdate, SubagentTaskResult, SubagentTaskSpec, MAX_DELEGATED_SUBTASKS,
};
use crate::packer::{
    build_task_packet, format_coder_prompts, format_planner_prompts, format_repair_prompts,
    format_researcher_prompts, select_relevant_files,
};
use crate::planner::parse_or_synthesize_plan;
use crate::{rank_workers_for_role_with_load, ElectionCandidate};
use symphony_inference::{
    parse_xml_tool_calls, AgentChatMessage, ToolCallRequest, ToolChatCompletionOutput,
};
use symphony_skills::{McpClientManager, SkillCatalog, ToolRegistry};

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

fn flatten_agent_messages(messages: &[AgentChatMessage]) -> (String, String) {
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
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<WorktreeProvisionResult>>;

    fn snapshot_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
    ) -> BoxFuture<'_, Result<WorkspaceSnapshot>>;

    fn read_files(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        paths: Vec<String>,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>>;

    fn apply_coder_output(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        raw_output: String,
    ) -> BoxFuture<'_, Result<ApplyChangesResult>>;

    fn run_verification(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        command_override: Option<String>,
    ) -> BoxFuture<'_, Result<VerificationReport>>;

    fn capture_diff_and_checkpoint(
        &self,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        commit_message: String,
    ) -> BoxFuture<'_, Result<WorktreeDiffSummary>>;

    fn merge_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
        commit_title: String,
    ) -> BoxFuture<'_, Result<MergeWorktreeResult>>;

    fn discard_worktree(
        &self,
        workspace: RegisteredWorkspace,
        goal_id: Uuid,
    ) -> BoxFuture<'_, Result<DiscardWorktreeResult>>;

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
struct WorktreeWriteLockExecPort {
    inner: Arc<dyn WorkspaceExecPort>,
    write_lock: Arc<AsyncMutex<()>>,
}

impl WorktreeWriteLockExecPort {
    fn is_mutating_tool(tool_name: &str) -> bool {
        matches!(
            tool_name,
            "edit_file"
                | "write_file"
                | "delete_file"
                | "move_file"
                | "run_shell"
                | "run_tests"
                | "run_linter"
                | "git_commit"
                | "git_push"
                | "create_pull_request"
        )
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
            if Self::is_mutating_tool(&tool_name) {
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

const DEFAULT_LEASE_TTL_SECS: i64 = 180;
const MAX_WORKER_HANDOFFS_PER_TASK: usize = 4;
const DEFAULT_MAX_SLOTS_PER_WORKER: usize = 1;
const MAX_SUBAGENT_TOOL_TURNS: usize = 6;
const MAX_SUBAGENT_TOOL_CALLS_PER_TURN: usize = 6;
const SUBAGENT_TOOL_RESULT_MAX_CHARS: usize = 16_000;
const SUBAGENT_READ_ONLY_TOOLS: &[&str] = &[
    "read_file",
    "grep_search",
    "list_dir",
    "find_files",
    "symbol_outline",
];
const SUBAGENT_SCOPED_WRITE_TOOLS: &[&str] = &["edit_file", "write_file"];

/// RAII guard that releases an in-flight worker slot when a subtask turn finishes, yields, or errors.
struct WorkerSlotGuard {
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
    pub async fn submit_coding_goal(&self, req: SubmitCodingGoalRequest) -> Result<GoalDetailBundle> {
        let title = req.title.trim().to_string();
        let prompt = req.prompt.trim().to_string();
        if title.is_empty() || prompt.is_empty() {
            return Err(SymphonyError::Validation(
                "goal title and prompt cannot be empty".into(),
            ));
        }

        let ws = self
            .store
            .get_workspace(req.workspace_id)?
            .ok_or_else(|| {
                SymphonyError::NotFound(format!("registered workspace {}", req.workspace_id))
            })?;

        let (conductor_id, _) = self.mesh_port.local_node_identity()?;
        let goal = self.store.create_goal(
            Some(ws.id),
            &title,
            &prompt,
            Some(conductor_id.clone()),
        )?;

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

        let combined_prompt = format!(
            "{}\n\n--- Revision Request ---\n{}",
            goal.prompt, feedback
        );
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
        self.store.set_goal_worktree(goal.id, None, Some(&merge_res.merged_branch))?;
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

    async fn publish_bundle(&self, goal_id: Uuid) {
        if let Ok(Some(bundle)) = self.store.get_goal_bundle(goal_id) {
            self.mesh_port.on_goal_bundle_updated(bundle).await;
        }
    }

    async fn drive_goal_pipeline(&self, goal_id: Uuid) -> Result<()> {
        let _ = self.store.reclaim_expired_leases(Utc::now());

        let goal = self
            .store
            .get_goal(goal_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("goal {goal_id}")))?;
        let ws_id = goal.workspace_id.ok_or_else(|| {
            SymphonyError::Validation(format!("goal {goal_id} has no workspace_id"))
        })?;
        let ws = self
            .store
            .get_workspace(ws_id)?
            .ok_or_else(|| SymphonyError::NotFound(format!("workspace {ws_id}")))?;

        let (conductor_id, conductor_name) = self.mesh_port.local_node_identity()?;
        let _ = self.store.set_goal_conductor(goal.id, &conductor_id);
        self.store
            .update_goal_status(goal.id, GoalStatus::Planning)?;
        self.publish_bundle(goal.id).await;

        // 1. Provision (or re-attach) isolated git worktree `.symphony/worktrees/goal-<id>`
        let provisioned = self.exec_port.provision_worktree(ws.clone(), goal.id).await?;
        let wt_path = provisioned.worktree_path.clone();
        self.store.set_goal_worktree(
            goal.id,
            Some(&wt_path),
            Some(&provisioned.branch_name),
        )?;
        self.store.append_message(
            goal.id,
            None,
            MessageRole::Conductor,
            Some(conductor_id.clone()),
            format!(
                "Conductor `{conductor_name}` provisioned isolated worktree `{}` on branch `{}`.",
                wt_path, provisioned.branch_name
            ),
        )?;
        self.publish_bundle(goal.id).await;

        // 2. Snapshot workspace files & interfaces
        let snapshot = self
            .exec_port
            .snapshot_files(ws.clone(), wt_path.clone())
            .await?;

        let explicit_cmd_override = self
            .goal_overrides
            .read()
            .ok()
            .and_then(|m| m.get(&goal.id).cloned())
            .or_else(|| ws.test_command.clone());

        // 3. Stage 1: Researcher Subtask (offloaded to Small/Medium idle worker if available!)
        let research_targets = select_relevant_files(
            &snapshot,
            &format!("{}\n{}", goal.title, goal.prompt),
            &[],
            4,
        );
        let research_files = self
            .exec_port
            .read_files(ws.clone(), wt_path.clone(), research_targets.clone())
            .await?;

        let research_packet = build_task_packet(
            AgentRole::Researcher,
            format!("Summarize relevant modules and test contracts for: {}", goal.title),
            research_targets,
            &snapshot,
            explicit_cmd_override.as_deref(),
            vec![],
        );
        let research_task = self.store.create_task(
            goal.id,
            None,
            AgentRole::Researcher,
            "Inspect repository files & summarize interfaces",
            vec![],
            research_packet.clone(),
        )?;
        self.publish_bundle(goal.id).await;

        let (res_sys, res_user) = format_researcher_prompts(
            &goal.title,
            &goal.prompt,
            &research_packet,
            &research_files,
        );
        let research_loop = self
            .execute_agentic_task(
                &goal,
                &research_task,
                &ws,
                &wt_path,
                res_sys,
                res_user,
                None,
                true,
            )
            .await?;
        let research_brief = research_loop.final_content;

        // 4. Stage 2: Conductor Task DAG Decomposition
        let planner_packet = build_task_packet(
            AgentRole::Conductor,
            format!("Decompose '{}' into scoped Coder subtasks", goal.title),
            vec![],
            &snapshot,
            explicit_cmd_override.as_deref(),
            vec![],
        );
        let planner_task = self.store.create_task(
            goal.id,
            Some(research_task.id),
            AgentRole::Conductor,
            "Plan multi-agent Task DAG & Context Packets",
            vec![research_task.id],
            planner_packet,
        )?;
        let (plan_sys, plan_user) =
            format_planner_prompts(&goal.title, &goal.prompt, &research_brief, &snapshot);
        let plan_completion = self
            .execute_scheduled_inference_task(&goal, &planner_task, plan_sys, plan_user)
            .await?;

        let planned_subtasks = parse_or_synthesize_plan(
            &plan_completion.content,
            &goal.title,
            &goal.prompt,
            &snapshot,
        );

        self.store
            .update_goal_status(goal.id, GoalStatus::Running)?;

        // Persist all Coder TaskNodes + downstream Verifier TaskNode in SQLite DAG!
        let mut coder_tasks: Vec<TaskNode> = Vec::with_capacity(planned_subtasks.len());
        for spec in &planned_subtasks {
            let mut deps = vec![planner_task.id];
            for &dep_idx in &spec.depends_on_indices {
                if let Some(upstream) = coder_tasks.get(dep_idx) {
                    deps.push(upstream.id);
                }
            }
            let targets = if spec.target_files.is_empty() {
                select_relevant_files(&snapshot, &spec.instructions, &[], 3)
            } else {
                spec.target_files.clone()
            };
            let pkt = build_task_packet(
                AgentRole::Coder,
                &spec.instructions,
                targets,
                &snapshot,
                explicit_cmd_override.as_deref(),
                vec![],
            );
            let created = self.store.create_task(
                goal.id,
                Some(planner_task.id),
                AgentRole::Coder,
                &spec.title,
                deps,
                pkt,
            )?;
            coder_tasks.push(created);
        }

        let coder_ids: Vec<Uuid> = coder_tasks.iter().map(|t| t.id).collect();
        let verifier_packet = build_task_packet(
            AgentRole::Verifier,
            "Apply patches in isolated git worktree and run verification suite",
            vec![],
            &snapshot,
            explicit_cmd_override.as_deref(),
            vec![],
        );
        let verifier_task = self.store.create_task(
            goal.id,
            Some(planner_task.id),
            AgentRole::Verifier,
            "Apply patches & run worktree verification tests",
            coder_ids.clone(),
            verifier_packet,
        )?;
        self.publish_bundle(goal.id).await;

        // 5. Stage 3: Parallel wave execution of Coder subtasks across idle LAN workers!
        let mut coder_outputs: BTreeMap<Uuid, WorkerCompletionPayload> = BTreeMap::new();
        let mut loop_touched_files: Vec<String> = Vec::new();
        loop {
            let refreshed_tasks = self.store.list_tasks_for_goal(goal.id)?;
            let ready_coders: Vec<TaskNode> = refreshed_tasks
                .iter()
                .filter(|t| {
                    coder_ids.contains(&t.id)
                        && matches!(t.status, TaskStatus::Ready | TaskStatus::YieldedRequeued)
                })
                .cloned()
                .collect();

            if ready_coders.is_empty() {
                let any_pending = refreshed_tasks.iter().any(|t| {
                    coder_ids.contains(&t.id)
                        && matches!(t.status, TaskStatus::Pending | TaskStatus::Leased)
                });
                if !any_pending {
                    break;
                }
                return Err(SymphonyError::Orchestration(
                    "Task DAG deadlocked with pending Coder tasks".into(),
                ));
            }

            // Dispatch all ready Coder subtasks in parallel across idle mesh workers, while
            // serializing mutating tool writes against the shared git worktree.
            let wave_exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(WorktreeWriteLockExecPort {
                inner: Arc::clone(&self.exec_port),
                write_lock: Arc::new(AsyncMutex::new(())),
            });
            let mut wave_futs = Vec::with_capacity(ready_coders.len());
            for task in ready_coders {
                let engine = self.clone();
                let goal_clone = goal.clone();
                let ws_clone = ws.clone();
                let wt_clone = wt_path.clone();
                let brief_clone = research_brief.clone();
                let snap_clone = snapshot.clone();
                let exec_override = Arc::clone(&wave_exec_port);
                wave_futs.push(async move {
                    let read_targets = if task.packet.target_files.is_empty() {
                        select_relevant_files(&snap_clone, &task.packet.instructions, &[], 3)
                    } else {
                        task.packet.target_files.clone()
                    };
                    let existing_contents = engine
                        .exec_port
                        .read_files(ws_clone.clone(), wt_clone.clone(), read_targets)
                        .await?;
                    let (sys_p, usr_p) = format_coder_prompts(
                        &goal_clone.title,
                        &goal_clone.prompt,
                        &brief_clone,
                        &task.packet,
                        &existing_contents,
                    );
                    let loop_res = engine
                        .execute_agentic_task_with_exec(
                            &goal_clone,
                            &task,
                            &ws_clone,
                            &wt_clone,
                            sys_p,
                            usr_p,
                            None,
                            false,
                            &exec_override,
                        )
                        .await?;
                    let (local_id, local_name) = engine.mesh_port.local_node_identity()?;
                    let out = WorkerCompletionPayload {
                        content: loop_res.final_content,
                        tokens_generated: loop_res.tokens_generated,
                        tok_per_sec: loop_res.tok_per_sec,
                        model_id: loop_res.model_id,
                        responder_node_id: local_id,
                        responder_display_name: local_name,
                        tool_calls: Vec::new(),
                    };
                    Ok::<(Uuid, WorkerCompletionPayload, Vec<String>), SymphonyError>((
                        task.id,
                        out,
                        loop_res.modified_files,
                    ))
                });
            }

            let wave_results = join_all(wave_futs).await;
            for res in wave_results {
                let (tid, payload, edited) = res?;
                for f in edited {
                    if !loop_touched_files.contains(&f) {
                        loop_touched_files.push(f);
                    }
                }
                coder_outputs.insert(tid, payload);
            }
            self.publish_bundle(goal.id).await;
        }

        // 6. Stage 4: Verifier — apply Coder edits into worktree & run sandboxed test runner!
        let verifier_lease =
            self.store
                .acquire_task_lease(verifier_task.id, &conductor_id, DEFAULT_LEASE_TTL_SECS)?;
        let verifier_run = self.store.record_run_start(
            verifier_task.id,
            verifier_lease.id,
            &conductor_id,
            "symphony-exec",
        )?;

        let mut touched_files = loop_touched_files;
        for ctask in &coder_tasks {
            if let Some(out) = coder_outputs.get(&ctask.id) {
                match self
                    .exec_port
                    .apply_coder_output(ws.clone(), wt_path.clone(), out.content.clone())
                    .await
                {
                    Ok(applied) => {
                        for f in applied.modified_files {
                            if !touched_files.contains(&f) {
                                touched_files.push(f);
                            }
                        }
                    }
                    Err(err) => {
                        warn!(
                            goal_id = %goal.id,
                            task_id = %ctask.id,
                            error = %err,
                            "Coder output contained no structured file blocks; continuing verification"
                        );
                    }
                }
            }
        }

        let mut report = self
            .exec_port
            .run_verification(ws.clone(), wt_path.clone(), explicit_cmd_override.clone())
            .await?;

        // Bounded Self-Repair Loop: if initial verification fails, run 1 targeted repair subtask!
        if !report.passed {
            let combined_diag = format!("{}\n{}", report.stdout.trim(), report.stderr.trim());
            self.store.append_message(
                goal.id,
                Some(verifier_task.id),
                MessageRole::System,
                Some(conductor_id.clone()),
                format!(
                    "Initial verification failed (`{}`). Triggering automatic Coder self-repair pass...",
                    report.command
                ),
            )?;

            let repair_targets = if touched_files.is_empty() {
                select_relevant_files(&snapshot, &goal.prompt, &[], 4)
            } else {
                touched_files.clone()
            };
            let current_files = self
                .exec_port
                .read_files(ws.clone(), wt_path.clone(), repair_targets.clone())
                .await?;

            let repair_pkt = build_task_packet(
                AgentRole::Coder,
                format!("Repair verification failure for `{}`", report.command),
                repair_targets,
                &snapshot,
                Some(&report.command),
                vec!["Fix all compiler and test errors reported in diagnostics.".into()],
            );
            let repair_task = self.store.create_task(
                goal.id,
                Some(verifier_task.id),
                AgentRole::Coder,
                "Self-repair failing verification checks",
                vec![],
                repair_pkt,
            )?;
            let (rep_sys, rep_usr) = format_repair_prompts(
                &goal.title,
                &goal.prompt,
                &report.command,
                &combined_diag,
                &current_files,
            );
            if let Ok(rep_loop) = self
                .execute_agentic_task(
                    &goal,
                    &repair_task,
                    &ws,
                    &wt_path,
                    rep_sys,
                    rep_usr,
                    Some(6),
                    false,
                )
                .await
            {
                let mut repair_changed = false;
                for f in rep_loop.modified_files {
                    repair_changed = true;
                    if !touched_files.contains(&f) {
                        touched_files.push(f);
                    }
                }
                if let Ok(applied) = self
                    .exec_port
                    .apply_coder_output(ws.clone(), wt_path.clone(), rep_loop.final_content)
                    .await
                {
                    if !applied.modified_files.is_empty() {
                        repair_changed = true;
                    }
                    for f in applied.modified_files {
                        if !touched_files.contains(&f) {
                            touched_files.push(f);
                        }
                    }
                }
                if repair_changed {
                    report = self
                        .exec_port
                        .run_verification(ws.clone(), wt_path.clone(), explicit_cmd_override)
                        .await?;
                }
            }
        }

        let report_json = serde_json::to_string_pretty(&report)?;
        self.store.add_artifact(
            goal.id,
            Some(verifier_task.id),
            ArtifactKind::TestReport,
            format!(
                "{} · `{}`",
                if report.passed { "PASSED" } else { "FAILED" },
                report.command
            ),
            Some(wt_path.clone()),
            None,
            &report_json,
        )?;

        // Capture Unified Diff + commit checkpoint on isolated `symphony/goal-*` branch!
        let diff_summary = self
            .exec_port
            .capture_diff_and_checkpoint(
                ws.clone(),
                wt_path.clone(),
                format!("Symphony goal: {}", goal.title),
            )
            .await?;

        self.store.add_artifact(
            goal.id,
            Some(verifier_task.id),
            ArtifactKind::UnifiedDiff,
            format!(
                "Unified Diff ({} file(s), +{} / -{})",
                diff_summary.changed_files.len(),
                diff_summary.insertions,
                diff_summary.deletions
            ),
            Some(wt_path.clone()),
            Some(diff_summary.diff_sha256.clone()),
            &diff_summary.unified_diff,
        )?;

        let brief_markdown = format!(
            "### Goal Summary: {}\n- **Isolated Branch:** `{}`\n- **Changed Files ({}):** {}\n- **Diff Stats:** `+{} / -{}`\n- **Verification:** {}\n\n#### Researcher Notes\n{}",
            goal.title,
            provisioned.branch_name,
            diff_summary.changed_files.len(),
            if diff_summary.changed_files.is_empty() {
                "none".to_string()
            } else {
                diff_summary.changed_files.join(", ")
            },
            diff_summary.insertions,
            diff_summary.deletions,
            report.summary,
            research_brief.trim()
        );

        self.store.add_artifact(
            goal.id,
            Some(verifier_task.id),
            ArtifactKind::SummaryBrief,
            "Orchestration Summary Brief",
            Some(wt_path),
            None,
            &brief_markdown,
        )?;

        let _ = self.store.complete_task_lease(
            verifier_lease.id,
            verifier_run.id,
            0,
            0.0,
            &report.summary,
        )?;

        let final_status = if report.passed {
            GoalStatus::ReadyForReview
        } else {
            GoalStatus::Failed
        };
        self.store.update_goal_status(goal.id, final_status)?;
        self.store.append_message(
            goal.id,
            Some(verifier_task.id),
            MessageRole::Conductor,
            Some(conductor_id),
            if report.passed {
                format!(
                    "Goal ready for review! {} (+{} / -{} across {} file(s)). Open Review Queue to inspect diff and Merge.",
                    report.summary,
                    diff_summary.insertions,
                    diff_summary.deletions,
                    diff_summary.changed_files.len()
                )
            } else {
                format!(
                    "Verification checks did not pass ({}). Inspect the Test Report & Diff in Review Queue to Request Revision or Discard.",
                    report.summary
                )
            },
        )?;

        self.publish_bundle(goal.id).await;
        Ok(())
    }

    /// Runs a multi-turn ReAct tool/skill loop for a `TaskNode` while preserving `<500ms` preemption
    /// and LAN idle-worker scheduling on every inference turn.
    #[allow(clippy::too_many_arguments)]
    async fn execute_agentic_task(
        &self,
        goal: &Goal,
        task: &TaskNode,
        workspace: &RegisteredWorkspace,
        worktree_path: &str,
        system_prompt: String,
        user_prompt: String,
        max_turns: Option<usize>,
        read_only: bool,
    ) -> Result<crate::agent_loop::AgentLoopResult> {
        self.execute_agentic_task_with_exec(
            goal,
            task,
            workspace,
            worktree_path,
            system_prompt,
            user_prompt,
            max_turns,
            read_only,
            &self.exec_port,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_agentic_task_with_exec(
        &self,
        goal: &Goal,
        task: &TaskNode,
        workspace: &RegisteredWorkspace,
        worktree_path: &str,
        system_prompt: String,
        user_prompt: String,
        max_turns: Option<usize>,
        read_only: bool,
        exec_port: &Arc<dyn WorkspaceExecPort>,
    ) -> Result<crate::agent_loop::AgentLoopResult> {
        struct ScheduledTaskLlmAdapter<'a> {
            engine: &'a OrchestratorEngine,
            goal: &'a Goal,
            task: &'a TaskNode,
        }

        impl<'a> AgentLlmPort for ScheduledTaskLlmAdapter<'a> {
            fn complete_turn<'b>(
                &'b self,
                messages: Vec<AgentChatMessage>,
                openai_tools: Vec<serde_json::Value>,
            ) -> BoxFuture<'b, Result<ToolChatCompletionOutput>> {
                Box::pin(async move {
                    let payload = self
                        .engine
                        .execute_scheduled_inference_turn(
                            self.goal,
                            self.task,
                            messages,
                            openai_tools,
                        )
                        .await?;
                    let tool_calls = if !payload.tool_calls.is_empty() {
                        payload.tool_calls
                    } else {
                        parse_xml_tool_calls(&payload.content)
                    };
                    Ok(ToolChatCompletionOutput {
                        content: payload.content,
                        tool_calls,
                        tokens_generated: payload.tokens_generated,
                        tok_per_sec: payload.tok_per_sec,
                        model_id: payload.model_id,
                    })
                })
            }
        }

        let catalog = SkillCatalog::discover(
            self.global_skills_dir.as_deref(),
            Some(std::path::Path::new(&workspace.root_path)),
        );
        let mut registry = ToolRegistry::with_builtins();
        if let Some(ref mcp) = self.mcp_manager {
            mcp.sync_into_registry(&mut registry);
        }
        let active_context_length = self
            .mesh_port
            .list_worker_candidates()
            .await
            .ok()
            .and_then(|candidates| {
                let empty_slots = HashMap::new();
                let ranked = rank_workers_for_role_with_load(
                    task.role,
                    &candidates,
                    &[],
                    &empty_slots,
                    usize::MAX,
                    None,
                );
                if let Some(best_id) = ranked.first() {
                    if let Some(ctx) = candidates
                        .iter()
                        .find(|c| &c.manifest.node_id == best_id)
                        .map(|c| c.manifest.compute.context_length)
                        .filter(|&ctx| ctx > 0)
                    {
                        return Some(ctx);
                    }
                }
                candidates
                    .into_iter()
                    .filter(|c| {
                        c.manifest.compute.share_enabled
                            && c.manifest
                                .has_capability(symphony_core::domain::NodeCapability::Inference)
                    })
                    .map(|c| c.manifest.compute.context_length)
                    .filter(|&ctx| ctx > 0)
                    .max()
            })
            .unwrap_or(8_192);

        let cfg = AgentLoopConfig {
            role: task.role,
            max_turns,
            context_length: Some(active_context_length),
            read_only,
            goal_id: goal.id,
            task_id: Some(task.id),
            workspace: workspace.clone(),
            worktree_path: worktree_path.to_string(),
            include_xml_tool_guide: true,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
        };
        let llm = ScheduledTaskLlmAdapter {
            engine: self,
            goal,
            task,
        };
        let goal_id = goal.id;
        let task_id = task.id;

        run_agent_loop(
            &cfg,
            &system_prompt,
            &user_prompt,
            vec![],
            &self.store,
            exec_port,
            &llm,
            &registry,
            &catalog,
            self.mcp_manager.as_ref(),
            move |ev| match ev {
                AgentLoopEvent::SkillLoaded { skill_name, scope } => {
                    debug!(%goal_id, %task_id, %skill_name, %scope, "agent loaded skill");
                }
                AgentLoopEvent::ToolStart {
                    turn,
                    call_id,
                    tool_name,
                    ..
                } => {
                    debug!(%goal_id, %task_id, turn, %call_id, %tool_name, "agent tool start");
                }
                AgentLoopEvent::ToolEnd {
                    turn,
                    call_id,
                    tool_name,
                    success,
                    duration_ms,
                    ..
                } => {
                    debug!(%goal_id, %task_id, turn, %call_id, %tool_name, success, duration_ms, "agent tool end");
                }
                AgentLoopEvent::ToolBackgrounded {
                    turn,
                    job_id,
                    tool_name,
                    ..
                } => {
                    info!(%goal_id, %task_id, turn, %job_id, %tool_name, "agent tool backgrounded");
                }
                AgentLoopEvent::BackgroundJobCompleted {
                    job_id,
                    tool_name,
                    success,
                    duration_ms,
                    ..
                } => {
                    info!(%goal_id, %task_id, %job_id, %tool_name, success, duration_ms, "agent background job completed");
                }
                AgentLoopEvent::TextDelta { .. } => {}
                AgentLoopEvent::SubagentProgress(_) => {}
            },
        )
        .await
    }

    /// Atomically selects the highest-ranked available remote worker for `role` that still has free
    /// concurrency capacity (`< max_slots_per_worker`) and reserves a slot via an RAII `WorkerSlotGuard`.
    fn try_reserve_best_worker(
        &self,
        role: AgentRole,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
        preferred_worker: Option<&NodeId>,
    ) -> Option<(NodeId, WorkerSlotGuard)> {
        let mut slots = self.in_flight_slots.lock().ok()?;
        let ranked = rank_workers_for_role_with_load(
            role,
            remote_candidates,
            excluded,
            &slots,
            self.max_slots_per_worker,
            preferred_worker,
        );
        let worker_id = ranked.into_iter().next()?;
        *slots.entry(worker_id.clone()).or_insert(0) += 1;
        let guard = WorkerSlotGuard {
            slots: self.in_flight_slots.clone(),
            slot_released: self.slot_released.clone(),
            worker_id: worker_id.clone(),
        };
        Some((worker_id, guard))
    }

    /// Returns `true` if there is at least one non-excluded remote worker that is currently busy
    /// computing another in-flight subtask (and therefore may soon free a slot to take over a
    /// yielded/failed task if local Conductor fallback is unavailable).
    fn has_busy_eligible_remote_worker(
        &self,
        role: AgentRole,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
    ) -> bool {
        let Ok(slots) = self.in_flight_slots.lock() else {
            return false;
        };
        if slots.is_empty() {
            return false;
        }
        let empty = HashMap::new();
        let all_eligible = rank_workers_for_role_with_load(
            role,
            remote_candidates,
            excluded,
            &empty,
            usize::MAX,
            None,
        );
        all_eligible.iter().any(|wid| slots.get(wid).copied().unwrap_or(0) > 0)
            || remote_candidates.iter().any(|c| {
                !excluded.contains(&c.manifest.node_id)
                    && c.manifest.compute.share_enabled
                    && c.manifest.has_capability(symphony_core::domain::NodeCapability::Inference)
                    && slots.get(&c.manifest.node_id).copied().unwrap_or(0) > 0
            })
    }

    /// Returns concise diagnostic reasons why non-excluded remote candidates were not eligible
    /// for dispatch (e.g. `Android: state=ActiveUser`, `Android: busy 1/1`).
    fn describe_ineligible_remote_workers(
        &self,
        remote_candidates: &[ElectionCandidate],
        excluded: &[NodeId],
    ) -> Vec<String> {
        let slots = self
            .in_flight_slots
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut notes = Vec::new();
        for c in remote_candidates {
            if excluded.contains(&c.manifest.node_id) {
                continue;
            }
            let m = &c.manifest;
            let in_flight = slots.get(&m.node_id).copied().unwrap_or(0);
            let mut reasons = Vec::new();
            if !m.compute.share_enabled {
                reasons.push("sharing paused".to_string());
            }
            if !m.has_capability(symphony_core::domain::NodeCapability::Inference) {
                reasons.push("no inference capability".to_string());
            }
            if m.compute.loaded_model.is_none() && !c.has_cached_models {
                reasons.push("no loaded or cached model".to_string());
            }
            if !m.state.is_available_for_work() {
                reasons.push(format!("state={:?}", m.state));
            }
            if matches!(
                m.power.thermal,
                symphony_core::domain::ThermalStatus::Serious
                    | symphony_core::domain::ThermalStatus::Critical
            ) {
                reasons.push(format!("thermal={:?}", m.power.thermal));
            }
            if in_flight >= self.max_slots_per_worker {
                reasons.push(format!("busy {in_flight}/{}", self.max_slots_per_worker));
            }
            if !reasons.is_empty() {
                notes.push(format!("{} skipped ({})", m.display_name, reasons.join(", ")));
            }
        }
        notes
    }

    /// Executes an ad-hoc subagent inference subtask (e.g. from Workspace Chat's `delegate_subtasks`
    /// tool) across idle connected devices using the same per-worker slot reservation, role-aware
    /// ranking, and `<500ms` preemption handoff as Autonomous Coding Goals.
    pub async fn execute_ad_hoc_subtask(
        &self,
        role: AgentRole,
        title: &str,
        system_prompt: String,
        user_prompt: String,
    ) -> Result<WorkerCompletionPayload> {
        let (local_conductor_id, _local_conductor_name) = self.mesh_port.local_node_identity()?;
        let mut excluded: Vec<NodeId> = Vec::new();
        let task_id = Uuid::new_v4();

        for _wait_round in 0..=MAX_WORKER_HANDOFFS_PER_TASK {
            if role != AgentRole::Conductor {
                for _attempt in 0..MAX_WORKER_HANDOFFS_PER_TASK {
                    let candidates = self.mesh_port.list_worker_candidates().await.unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();

                    let Some((worker_id, _slot_guard)) =
                        self.try_reserve_best_worker(role, &remote_candidates, &excluded, None)
                    else {
                        break;
                    };

                    let lease_id = Uuid::new_v4();
                    let step_res = self
                        .mesh_port
                        .execute_on_remote_worker(
                            worker_id.clone(),
                            task_id,
                            lease_id,
                            system_prompt.clone(),
                            user_prompt.clone(),
                        )
                        .await;

                    match step_res {
                        Ok(WorkerSubtaskStep::Completed(done)) => return Ok(done),
                        Ok(WorkerSubtaskStep::Yielded(ev)) => {
                            info!(
                                task = %title,
                                worker = %worker_id,
                                reason = ?ev.reason,
                                "ad-hoc subagent yielded; failing over to next eligible device"
                            );
                            excluded.push(worker_id);
                        }
                        Err(err) => {
                            warn!(
                                task = %title,
                                worker = %worker_id,
                                error = %err,
                                "ad-hoc subagent failed; failing over"
                            );
                            excluded.push(worker_id);
                        }
                    }
                }
            }

            match self
                .mesh_port
                .execute_on_local_conductor(system_prompt.clone(), user_prompt.clone())
                .await
            {
                Ok(done) => return Ok(done),
                Err(local_err) => {
                    // If other non-excluded remote devices are currently computing their own tasks,
                    // wait for a slot to free up and hand off to them instead of failing the wave!
                    let candidates = self.mesh_port.list_worker_candidates().await.unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();
                    if role != AgentRole::Conductor
                        && self.has_busy_eligible_remote_worker(role, &remote_candidates, &excluded)
                    {
                        info!(
                            task = %title,
                            error = %local_err,
                            "local conductor fallback unavailable while sibling workers are busy; waiting for next free worker slot"
                        );
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            self.slot_released.notified(),
                        )
                        .await;
                        continue;
                    }
                    return Err(local_err);
                }
            }
        }

        self.mesh_port
            .execute_on_local_conductor(system_prompt, user_prompt)
            .await
    }

    /// Executes a single structured inference turn for an ad-hoc delegated subagent with sticky
    /// worker KV-cache affinity, `<500ms` preemption handoff, and busy-worker slot waiting.
    /// When `allow_failover` is `false` (i.e. after a scoped write has already mutated disk),
    /// a yield or error returns immediately instead of blindly retrying on another peer.
    #[allow(clippy::too_many_arguments)]
    async fn execute_ad_hoc_turn(
        &self,
        task_id: Uuid,
        role: AgentRole,
        title: &str,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
        allow_failover: bool,
        progress: Option<&SubagentProgressCtx>,
        routing_notes: &mut Vec<String>,
    ) -> Result<WorkerCompletionPayload> {
        let (local_conductor_id, local_conductor_name) = self.mesh_port.local_node_identity()?;
        let mut excluded: Vec<NodeId> = Vec::new();
        let use_structured = !openai_tools.is_empty() || messages.len() > 2;
        let (flat_sys, flat_user) = flatten_agent_messages(&messages);
        let max_wait_rounds = if allow_failover {
            MAX_WORKER_HANDOFFS_PER_TASK
        } else {
            0
        };

        for _wait_round in 0..=max_wait_rounds {
            if role != AgentRole::Conductor {
                let max_attempts = if allow_failover {
                    MAX_WORKER_HANDOFFS_PER_TASK
                } else {
                    1
                };
                for _attempt in 0..max_attempts {
                    let candidates = self.mesh_port.list_worker_candidates().await.unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();

                    let preferred_worker = self
                        .task_worker_affinity
                        .read()
                        .ok()
                        .and_then(|m| m.get(&task_id).cloned());

                    let Some((worker_id, _slot_guard)) = self.try_reserve_best_worker(
                        role,
                        &remote_candidates,
                        &excluded,
                        preferred_worker.as_ref(),
                    ) else {
                        if excluded.is_empty() && !remote_candidates.is_empty() {
                            for note in
                                self.describe_ineligible_remote_workers(&remote_candidates, &excluded)
                            {
                                if !routing_notes.contains(&note) {
                                    routing_notes.push(note);
                                }
                            }
                        }
                        break;
                    };

                    let worker_name = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id)
                        .map(|c| c.manifest.display_name.clone())
                        .unwrap_or_else(|| worker_id.to_string());
                    let worker_model = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id)
                        .and_then(|c| c.manifest.compute.loaded_model.clone());
                    if let Some(p) = progress {
                        p.emit_running(&worker_name, worker_model);
                    }

                    let lease_id = Uuid::new_v4();
                    let step_res = if use_structured {
                        self.mesh_port
                            .execute_on_remote_worker_with_tools(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                messages.clone(),
                                openai_tools.clone(),
                            )
                            .await
                    } else {
                        self.mesh_port
                            .execute_on_remote_worker(
                                worker_id.clone(),
                                task_id,
                                lease_id,
                                flat_sys.clone(),
                                flat_user.clone(),
                            )
                            .await
                    };

                    match step_res {
                        Ok(WorkerSubtaskStep::Completed(done)) => {
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.insert(task_id, worker_id);
                            }
                            return Ok(done);
                        }
                        Ok(WorkerSubtaskStep::Yielded(ev)) => {
                            info!(
                                task = %title,
                                worker = %worker_id,
                                reason = ?ev.reason,
                                allow_failover,
                                "ad-hoc tool subagent yielded"
                            );
                            let note = format!("{worker_name} yielded ({:?})", ev.reason);
                            if !routing_notes.contains(&note) {
                                routing_notes.push(note);
                            }
                            if let Some(p) = progress {
                                p.emit_yielded(&worker_name, format!("{:?}", ev.reason));
                            }
                            if !allow_failover {
                                return Err(SymphonyError::Orchestration(format!(
                                    "worker '{}' yielded ({:?}) after modifying files; halting failover to avoid duplicate edits",
                                    worker_name, ev.reason
                                )));
                            }
                            excluded.push(worker_id);
                        }
                        Err(err) => {
                            warn!(
                                task = %title,
                                worker = %worker_id,
                                error = %err,
                                allow_failover,
                                "ad-hoc tool subagent failed"
                            );
                            let note = format!("{worker_name} failed ({err})");
                            if !routing_notes.contains(&note) {
                                routing_notes.push(note);
                            }
                            if let Some(p) = progress {
                                p.emit_failover(&worker_name, err.to_string());
                            }
                            if !allow_failover {
                                return Err(err);
                            }
                            excluded.push(worker_id);
                        }
                    }
                }
            }

            if let Some(p) = progress {
                p.emit_running(&local_conductor_name, None);
            }
            let local_res = if use_structured {
                self.mesh_port
                    .execute_on_local_conductor_with_tools(messages.clone(), openai_tools.clone())
                    .await
            } else {
                self.mesh_port
                    .execute_on_local_conductor(flat_sys.clone(), flat_user.clone())
                    .await
            };

            match local_res {
                Ok(done) => return Ok(done),
                Err(local_err) => {
                    if !allow_failover {
                        return Err(local_err);
                    }
                    let candidates = self.mesh_port.list_worker_candidates().await.unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();
                    if role != AgentRole::Conductor
                        && self.has_busy_eligible_remote_worker(role, &remote_candidates, &excluded)
                    {
                        info!(
                            task = %title,
                            error = %local_err,
                            "local conductor fallback unavailable while sibling workers are busy; waiting for next free worker slot"
                        );
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            self.slot_released.notified(),
                        )
                        .await;
                        continue;
                    }
                    return Err(local_err);
                }
            }
        }

        if use_structured {
            self.mesh_port
                .execute_on_local_conductor_with_tools(messages, openai_tools)
                .await
        } else {
            self.mesh_port
                .execute_on_local_conductor(flat_sys, flat_user)
                .await
        }
    }

    /// Executes an ad-hoc delegated subagent with a bounded workspace tool loop:
    /// - Always exposes read-only tools (`read_file`, `grep_search`, `list_dir`, `find_files`, `symbol_outline`).
    /// - When `allow_writes` is true and `role == AgentRole::Coder` with non-empty `owned_target_files`,
    ///   also exposes `edit_file` and `write_file` strictly confined to `owned_target_files`,
    ///   serialized via `exec_port` (wrapped in `WorktreeWriteLockExecPort`), and halts blind
    ///   preemption failover after any write occurs.
    #[allow(clippy::too_many_arguments)]
    async fn execute_ad_hoc_subtask_with_tools(
        &self,
        role: AgentRole,
        title: &str,
        system_prompt: String,
        user_prompt: String,
        workspace: RegisteredWorkspace,
        worktree_path: String,
        exec_port: Arc<dyn WorkspaceExecPort>,
        allow_writes: bool,
        owned_target_files: Vec<String>,
        progress: Option<&SubagentProgressCtx>,
    ) -> Result<(WorkerCompletionPayload, Vec<String>, Vec<String>)> {
        let task_id = Uuid::new_v4();
        let owned_set: HashSet<String> = owned_target_files
            .iter()
            .filter_map(|p| normalize_rel_path(p))
            .collect();
        let writes_enabled = allow_writes && role == AgentRole::Coder && !owned_set.is_empty();

        let registry = ToolRegistry::with_builtins();
        let tool_defs: Vec<_> = registry
            .tools_for_filter(&symphony_skills::ToolFilter {
                role: Some(if writes_enabled {
                    AgentRole::Coder
                } else {
                    AgentRole::Researcher
                }),
                read_only: !writes_enabled,
                allow_web_tools: false,
                allow_git_push: false,
                allow_delegation: false,
                preferred_tools: None,
            })
            .into_iter()
            .filter(|t| {
                SUBAGENT_READ_ONLY_TOOLS.contains(&t.name.as_str())
                    || (writes_enabled && SUBAGENT_SCOPED_WRITE_TOOLS.contains(&t.name.as_str()))
            })
            .collect();
        let openai_tools = ToolRegistry::to_openai_tools_json(&tool_defs);

        let mut messages = vec![
            AgentChatMessage::system(system_prompt),
            AgentChatMessage::user(user_prompt),
        ];

        let mut total_tokens: u32 = 0;
        let mut last_payload: Option<WorkerCompletionPayload> = None;
        let mut mutated_files: Vec<String> = Vec::new();
        let mut routing_notes: Vec<String> = Vec::new();

        for turn in 0..MAX_SUBAGENT_TOOL_TURNS {
            let is_final_turn = turn + 1 >= MAX_SUBAGENT_TOOL_TURNS;
            let turn_tools = if is_final_turn {
                Vec::new()
            } else {
                openai_tools.clone()
            };

            let allow_failover = mutated_files.is_empty();
            let completion = self
                .execute_ad_hoc_turn(
                    task_id,
                    role,
                    title,
                    messages.clone(),
                    turn_tools,
                    allow_failover,
                    progress,
                    &mut routing_notes,
                )
                .await;

            let completion = match completion {
                Ok(c) => c,
                Err(err) => {
                    if let Ok(mut aff) = self.task_worker_affinity.write() {
                        aff.remove(&task_id);
                    }
                    if !mutated_files.is_empty() {
                        let base = last_payload.unwrap_or_else(|| WorkerCompletionPayload {
                            content: String::new(),
                            tokens_generated: total_tokens,
                            tok_per_sec: 0.0,
                            model_id: "unknown".into(),
                            responder_node_id: NodeId::new("node_unknown")
                                .unwrap_or_else(|_| NodeId::new("node_fallback").unwrap()),
                            responder_display_name: "interrupted".into(),
                            tool_calls: Vec::new(),
                        });
                        return Ok((
                            WorkerCompletionPayload {
                                content: format!(
                                    "[Subagent interrupted after modifying: {}. Failover was halted to avoid duplicate writes: {err}]",
                                    mutated_files.join(", ")
                                ),
                                tokens_generated: total_tokens,
                                ..base
                            },
                            mutated_files,
                            routing_notes,
                        ));
                    }
                    return Err(err);
                }
            };

            total_tokens = total_tokens.saturating_add(completion.tokens_generated);
            let mut tool_calls = completion.tool_calls.clone();
            if tool_calls.is_empty() && !is_final_turn {
                tool_calls = parse_xml_tool_calls(&completion.content);
            }

            if tool_calls.is_empty() || is_final_turn {
                if let Ok(mut aff) = self.task_worker_affinity.write() {
                    aff.remove(&task_id);
                }
                return Ok((
                    WorkerCompletionPayload {
                        tokens_generated: total_tokens,
                        ..completion
                    },
                    mutated_files,
                    routing_notes,
                ));
            }

            let capped_calls: Vec<ToolCallRequest> = tool_calls
                .into_iter()
                .take(MAX_SUBAGENT_TOOL_CALLS_PER_TURN)
                .collect();
            let assistant_text = (!completion.content.trim().is_empty()).then_some(completion.content.clone());
            messages.push(AgentChatMessage::assistant_with_tool_calls(
                assistant_text,
                &capped_calls,
            ));

            for call in &capped_calls {
                if let Some(p) = progress {
                    let detail = summarize_subagent_tool_args(&call.name, &call.arguments);
                    p.emit_tool_call(
                        &completion.responder_display_name,
                        Some(completion.model_id.clone()),
                        &call.name,
                        detail,
                    );
                }

                let is_read_only = SUBAGENT_READ_ONLY_TOOLS.contains(&call.name.as_str());
                let is_scoped_write =
                    writes_enabled && SUBAGENT_SCOPED_WRITE_TOOLS.contains(&call.name.as_str());

                let tool_output = if is_read_only {
                    match exec_port
                        .execute_tool(
                            workspace.clone(),
                            worktree_path.clone(),
                            call.name.clone(),
                            call.arguments.clone(),
                        )
                        .await
                    {
                        Ok(out) if out.success => {
                            if out.output.chars().count() > SUBAGENT_TOOL_RESULT_MAX_CHARS {
                                let clipped: String = out
                                    .output
                                    .chars()
                                    .take(SUBAGENT_TOOL_RESULT_MAX_CHARS)
                                    .collect();
                                format!("{clipped}\n...[truncated to fit subagent context]")
                            } else {
                                out.output
                            }
                        }
                        Ok(out) => format!("ERROR: {}", out.output),
                        Err(err) => format!("ERROR: {err}"),
                    }
                } else if is_scoped_write {
                    let raw_path = call
                        .arguments
                        .get("path")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    match normalize_rel_path(raw_path) {
                        Some(norm_path) if owned_set.contains(&norm_path) => {
                            match exec_port
                                .execute_tool(
                                    workspace.clone(),
                                    worktree_path.clone(),
                                    call.name.clone(),
                                    call.arguments.clone(),
                                )
                                .await
                            {
                                Ok(out) if out.success => {
                                    if out.modified_files.is_empty() {
                                        if !mutated_files.contains(&norm_path) {
                                            mutated_files.push(norm_path);
                                        }
                                    } else {
                                        for f in &out.modified_files {
                                            if !mutated_files.contains(f) {
                                                mutated_files.push(f.clone());
                                            }
                                        }
                                    }
                                    out.output
                                }
                                Ok(out) => format!("ERROR: {}", out.output),
                                Err(err) => format!("ERROR: {err}"),
                            }
                        }
                        _ => format!(
                            "ERROR: write tool '{}' on '{}' is outside this subagent's owned target_files: [{}].",
                            call.name,
                            raw_path,
                            owned_target_files.join(", ")
                        ),
                    }
                } else {
                    format!(
                        "ERROR: tool '{}' is not permitted for delegated {} subagents.",
                        call.name,
                        if writes_enabled { "coder" } else { "read-only" }
                    )
                };

                messages.push(AgentChatMessage::tool_result(call.id.clone(), tool_output));
            }

            if turn + 2 >= MAX_SUBAGENT_TOOL_TURNS {
                messages.push(AgentChatMessage::user(
                    "Tool budget reached. Provide your concise final answer now summarizing everything you inspected and modified.",
                ));
            }

            last_payload = Some(completion);
        }

        if let Ok(mut aff) = self.task_worker_affinity.write() {
            aff.remove(&task_id);
        }

        last_payload
            .map(|p| (p, mutated_files, routing_notes))
            .ok_or_else(|| {
                SymphonyError::Orchestration(format!(
                    "delegated subagent '{title}' completed without producing a response"
                ))
            })
    }

    /// Schedules a single-turn inference `TaskNode` across eligible idle LAN workers.
    async fn execute_scheduled_inference_task(
        &self,
        goal: &Goal,
        task: &TaskNode,
        system_prompt: String,
        user_prompt: String,
    ) -> Result<WorkerCompletionPayload> {
        let messages = vec![
            AgentChatMessage::system(system_prompt),
            AgentChatMessage::user(user_prompt),
        ];
        self.execute_scheduled_inference_turn(goal, task, messages, Vec::new())
            .await
    }

    /// Schedules a structured multi-turn, tool-aware inference turn for `task` across eligible idle
    /// LAN workers with per-worker slot reservation, sticky KV-cache affinity, SQLite `TaskLease` +
    /// `TaskRun` tracking, and `<500ms` fast-yield preemption handoff (`PLAN.md` §5 & §6.2).
    async fn execute_scheduled_inference_turn(
        &self,
        goal: &Goal,
        task: &TaskNode,
        messages: Vec<AgentChatMessage>,
        openai_tools: Vec<serde_json::Value>,
    ) -> Result<WorkerCompletionPayload> {
        let (local_conductor_id, local_conductor_name) = self.mesh_port.local_node_identity()?;
        let mut excluded: Vec<NodeId> = Vec::new();
        let mut yield_handoffs = 0u32;
        let use_structured = !openai_tools.is_empty() || messages.len() > 2;
        let (flat_sys, flat_user) = flatten_agent_messages(&messages);

        for _wait_round in 0..=MAX_WORKER_HANDOFFS_PER_TASK {
            // Conductor planning tasks prefer running directly on the Conductor; Coder & Researcher tasks offload to idle workers first!
            if task.role != AgentRole::Conductor {
                for _attempt in 0..MAX_WORKER_HANDOFFS_PER_TASK {
                    let candidates = self.mesh_port.list_worker_candidates().await.unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();

                    let preferred_worker = self
                        .task_worker_affinity
                        .read()
                        .ok()
                        .and_then(|m| m.get(&task.id).cloned());

                    let Some((worker_id, _slot_guard)) = self.try_reserve_best_worker(
                        task.role,
                        &remote_candidates,
                        &excluded,
                        preferred_worker.as_ref(),
                    ) else {
                        break;
                    };

                    let worker_name = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id)
                        .map(|c| c.manifest.display_name.clone())
                        .unwrap_or_else(|| worker_id.to_string());
                    let worker_model = remote_candidates
                        .iter()
                        .find(|c| c.manifest.node_id == worker_id)
                        .and_then(|c| c.manifest.compute.loaded_model.clone())
                        .unwrap_or_else(|| "remote-gguf".to_string());

                    let lease = self.store.acquire_task_lease(
                        task.id,
                        &worker_id,
                        DEFAULT_LEASE_TTL_SECS,
                    )?;
                    let run = self
                        .store
                        .record_run_start(task.id, lease.id, &worker_id, &worker_model)?;

                    self.register_active_delegation(ActiveDelegationView {
                        goal_id: goal.id,
                        goal_title: goal.title.clone(),
                        task_id: task.id,
                        task_title: task.title.clone(),
                        role: task.role,
                        worker_node_id: worker_id.to_string(),
                        worker_display_name: worker_name.clone(),
                        is_remote_worker: true,
                        yield_handoffs,
                        started_at: Utc::now(),
                    });
                    self.publish_bundle(goal.id).await;

                    let step_res = if use_structured {
                        self.mesh_port
                            .execute_on_remote_worker_with_tools(
                                worker_id.clone(),
                                task.id,
                                lease.id,
                                messages.clone(),
                                openai_tools.clone(),
                            )
                            .await
                    } else {
                        self.mesh_port
                            .execute_on_remote_worker(
                                worker_id.clone(),
                                task.id,
                                lease.id,
                                flat_sys.clone(),
                                flat_user.clone(),
                            )
                            .await
                    };

                    self.clear_active_delegation(task.id);

                    match step_res {
                        Ok(WorkerSubtaskStep::Completed(done)) => {
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.insert(task.id, worker_id.clone());
                            }
                            let has_more_turns = !openai_tools.is_empty()
                                && (!done.tool_calls.is_empty()
                                    || !parse_xml_tool_calls(&done.content).is_empty());
                            if has_more_turns {
                                let _ = self.store.complete_turn_lease_keep_ready(
                                    lease.id,
                                    run.id,
                                    done.tokens_generated,
                                    done.tok_per_sec,
                                    &done.content,
                                )?;
                            } else {
                                let _ = self.store.complete_task_lease(
                                    lease.id,
                                    run.id,
                                    done.tokens_generated,
                                    done.tok_per_sec,
                                    &done.content,
                                )?;
                            }
                            self.store.append_message(
                                goal.id,
                                Some(task.id),
                                MessageRole::Worker,
                                Some(worker_id),
                                format!(
                                    "[{:?}] `{}` completed on **{}** (`{}`, {:.1} tok/s).",
                                    task.role,
                                    task.title,
                                    done.responder_display_name,
                                    done.model_id,
                                    done.tok_per_sec
                                ),
                            )?;
                            self.publish_bundle(goal.id).await;
                            return Ok(done);
                        }
                        Ok(WorkerSubtaskStep::Yielded(ev)) => {
                            yield_handoffs += 1;
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.remove(&task.id);
                            }
                            info!(
                                goal_id = %goal.id,
                                task_id = %task.id,
                                worker = %worker_id,
                                reason = ?ev.reason,
                                abort_latency_ms = ev.abort_latency_ms,
                                "worker preempted active DAG task; re-queuing to next eligible node"
                            );
                            let _ = self.store.record_run_yield(
                                run.id,
                                ev.generated_tokens,
                                ev.partial_output.as_deref(),
                                ev.reason,
                            );
                            let _ = self.store.yield_task_lease(lease.id, ev.reason);
                            self.store.append_message(
                                goal.id,
                                Some(task.id),
                                MessageRole::System,
                                Some(worker_id.clone()),
                                format!(
                                    "Worker **{worker_name}** yielded `{}` in {}ms (`{:?}`). Seamlessly re-queuing subtask...",
                                    task.title, ev.abort_latency_ms, ev.reason
                                ),
                            )?;
                            excluded.push(worker_id);
                            self.publish_bundle(goal.id).await;
                        }
                        Err(err) => {
                            if let Ok(mut aff) = self.task_worker_affinity.write() {
                                aff.remove(&task.id);
                            }
                            warn!(
                                goal_id = %goal.id,
                                task_id = %task.id,
                                worker = %worker_id,
                                error = %err,
                                "remote worker task attempt failed; failing over"
                            );
                            let _ = self
                                .store
                                .fail_task_lease(lease.id, Some(run.id), &err.to_string(), true);
                            excluded.push(worker_id);
                            self.publish_bundle(goal.id).await;
                        }
                    }
                }
            }

            // Fallback (or primary for Conductor role): execute on the Conductor node!
            let lease = self.store.acquire_task_lease(
                task.id,
                &local_conductor_id,
                DEFAULT_LEASE_TTL_SECS,
            )?;
            let run = self.store.record_run_start(
                task.id,
                lease.id,
                &local_conductor_id,
                "conductor-gguf",
            )?;

            self.register_active_delegation(ActiveDelegationView {
                goal_id: goal.id,
                goal_title: goal.title.clone(),
                task_id: task.id,
                task_title: task.title.clone(),
                role: task.role,
                worker_node_id: local_conductor_id.to_string(),
                worker_display_name: local_conductor_name.clone(),
                is_remote_worker: false,
                yield_handoffs,
                started_at: Utc::now(),
            });
            self.publish_bundle(goal.id).await;

            let local_res = if use_structured {
                self.mesh_port
                    .execute_on_local_conductor_with_tools(messages.clone(), openai_tools.clone())
                    .await
            } else {
                self.mesh_port
                    .execute_on_local_conductor(flat_sys.clone(), flat_user.clone())
                    .await
            };

            self.clear_active_delegation(task.id);

            match local_res {
                Ok(done) => {
                    let has_more_turns = !openai_tools.is_empty()
                        && (!done.tool_calls.is_empty()
                            || !parse_xml_tool_calls(&done.content).is_empty());
                    if has_more_turns {
                        let _ = self.store.complete_turn_lease_keep_ready(
                            lease.id,
                            run.id,
                            done.tokens_generated,
                            done.tok_per_sec,
                            &done.content,
                        )?;
                    } else {
                        let _ = self.store.complete_task_lease(
                            lease.id,
                            run.id,
                            done.tokens_generated,
                            done.tok_per_sec,
                            &done.content,
                        )?;
                    }
                    self.store.append_message(
                        goal.id,
                        Some(task.id),
                        if task.role == AgentRole::Conductor {
                            MessageRole::Conductor
                        } else {
                            MessageRole::Worker
                        },
                        Some(local_conductor_id),
                        format!(
                            "[{:?}] `{}` completed on **{}** (`{}`, {:.1} tok/s).",
                            task.role,
                            task.title,
                            done.responder_display_name,
                            done.model_id,
                            done.tok_per_sec
                        ),
                    )?;
                    self.publish_bundle(goal.id).await;
                    return Ok(done);
                }
                Err(err) => {
                    // If sibling compute devices are currently busy on other wave subtasks, requeue
                    // and wait for one of them to release a slot instead of failing the whole goal!
                    let candidates = self.mesh_port.list_worker_candidates().await.unwrap_or_default();
                    let remote_candidates: Vec<ElectionCandidate> = candidates
                        .into_iter()
                        .filter(|c| c.manifest.node_id != local_conductor_id)
                        .collect();
                    if task.role != AgentRole::Conductor
                        && self.has_busy_eligible_remote_worker(
                            task.role,
                            &remote_candidates,
                            &excluded,
                        )
                    {
                        info!(
                            goal_id = %goal.id,
                            task_id = %task.id,
                            error = %err,
                            "local conductor fallback unavailable while sibling workers are busy; waiting for next free worker slot"
                        );
                        let _ = self.store.fail_task_lease(
                            lease.id,
                            Some(run.id),
                            &err.to_string(),
                            true,
                        );
                        self.publish_bundle(goal.id).await;
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            self.slot_released.notified(),
                        )
                        .await;
                        continue;
                    }

                    let _ = self
                        .store
                        .fail_task_lease(lease.id, Some(run.id), &err.to_string(), false);
                    self.publish_bundle(goal.id).await;
                    return Err(err);
                }
            }
        }

        Err(SymphonyError::Orchestration(format!(
            "subtask '{}' exhausted all worker handoff retries",
            task.title
        )))
    }

    fn register_active_delegation(&self, view: ActiveDelegationView) {
        if let Ok(mut guard) = self.active_delegations.write() {
            guard.insert(view.task_id, view);
        }
    }

    fn clear_active_delegation(&self, task_id: Uuid) {
        if let Ok(mut guard) = self.active_delegations.write() {
            guard.remove(&task_id);
        }
    }
}

impl SubagentDelegationPort for OrchestratorEngine {
    fn delegate_subtasks(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
        self.delegate_subtasks_with_progress(subtasks, String::new(), None)
    }

    fn delegate_subtasks_with_progress(
        &self,
        subtasks: Vec<SubagentTaskSpec>,
        call_id: String,
        progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
    ) -> BoxFuture<'_, Result<Vec<SubagentTaskResult>>> {
        Box::pin(async move {
            let capped: Vec<SubagentTaskSpec> =
                subtasks.into_iter().take(MAX_DELEGATED_SUBTASKS).collect();
            if capped.is_empty() {
                return Ok(Vec::new());
            }
            let total_subagents = capped.len();

            if let Some(ref tx) = progress_tx {
                for (idx, spec) in capped.iter().enumerate() {
                    let _ = tx.send(SubagentProgressUpdate {
                        call_id: call_id.clone(),
                        subagent_index: idx,
                        total_subagents,
                        title: spec.title.clone(),
                        role: spec.role,
                        status: "queued".into(),
                        worker_display_name: None,
                        model_id: None,
                        tok_per_sec: None,
                        duration_ms: None,
                        tool_name: None,
                        tool_detail: None,
                        handoff_note: None,
                        output_preview: None,
                    });
                }
            }

            // Pace concurrent dispatch to live fleet capacity (+1 local fallback slot) so large
            // batches drain smoothly across available workers instead of thrashing handoffs.
            let local_id = self.mesh_port.local_node_identity().ok().map(|(id, _)| id);
            let remote_worker_slots = self
                .mesh_port
                .list_worker_candidates()
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|c| {
                    local_id.as_ref() != Some(&c.manifest.node_id)
                        && c.manifest.compute.share_enabled
                        && c.manifest
                            .has_capability(symphony_core::domain::NodeCapability::Inference)
                        && c.manifest.state.is_available_for_work()
                })
                .count()
                .saturating_mul(self.max_slots_per_worker.max(1));
            let max_concurrency = (remote_worker_slots + 1)
                .clamp(2, MAX_DELEGATED_SUBTASKS)
                .min(capped.len());

            let has_any_writer = capped.iter().any(|s| s.allow_writes);
            let shared_exec_port: Arc<dyn WorkspaceExecPort> = if has_any_writer {
                Arc::new(WorktreeWriteLockExecPort {
                    inner: Arc::clone(&self.exec_port),
                    write_lock: Arc::new(AsyncMutex::new(())),
                })
            } else {
                Arc::clone(&self.exec_port)
            };

            let futs = capped.into_iter().enumerate().map(|(idx, spec)| {
                let engine = self.clone();
                let exec_port = Arc::clone(&shared_exec_port);
                let progress = progress_tx.as_ref().map(|tx| SubagentProgressCtx {
                    tx: tx.clone(),
                    call_id: call_id.clone(),
                    subagent_index: idx,
                    total_subagents,
                    title: spec.title.clone(),
                    role: spec.role,
                });
                async move {
                    let started = std::time::Instant::now();
                    let title = spec.title.clone();
                    let role = spec.role;
                    let res = match match (spec.workspace, spec.worktree_path) {
                        (Some(ws), Some(wt)) => {
                            engine
                                .execute_ad_hoc_subtask_with_tools(
                                    spec.role,
                                    &spec.title,
                                    spec.system_prompt,
                                    spec.user_prompt,
                                    ws,
                                    wt,
                                    exec_port,
                                    spec.allow_writes,
                                    spec.owned_target_files,
                                    progress.as_ref(),
                                )
                                .await
                        }
                        _ => {
                            engine
                                .execute_ad_hoc_subtask(
                                    spec.role,
                                    &spec.title,
                                    spec.system_prompt,
                                    spec.user_prompt,
                                )
                                .await
                                .map(|p| (p, Vec::new(), Vec::new()))
                        }
                    } {
                        Ok((payload, modified_files, routing_notes)) => {
                            if let Some(ref p) = progress {
                                let brief = strip_think_blocks(&payload.content);
                                let preview: String = brief.chars().take(1_200).collect();
                                p.emit_completed(
                                    &payload.responder_display_name,
                                    &payload.model_id,
                                    payload.tok_per_sec,
                                    started.elapsed().as_millis() as u64,
                                    preview,
                                );
                            }
                            Ok(SubagentTaskResult {
                                title,
                                role,
                                content: payload.content,
                                responder_display_name: payload.responder_display_name,
                                model_id: payload.model_id,
                                tok_per_sec: payload.tok_per_sec,
                                modified_files,
                                routing_notes,
                            })
                        }
                        Err(err) => {
                            if let Some(ref p) = progress {
                                p.emit_failed(
                                    started.elapsed().as_millis() as u64,
                                    err.to_string(),
                                );
                            }
                            Err((title, role, err))
                        }
                    };
                    (idx, res)
                }
            });

            let mut indexed_results: Vec<(
                usize,
                std::result::Result<SubagentTaskResult, (String, AgentRole, SymphonyError)>,
            )> = stream::iter(futs)
                .buffer_unordered(max_concurrency)
                .collect()
                .await;
            indexed_results.sort_by_key(|(idx, _)| *idx);

            let mut completed = Vec::with_capacity(indexed_results.len());
            let mut failures: Vec<(String, AgentRole, SymphonyError)> = Vec::new();
            for (_, res) in indexed_results {
                match res {
                    Ok(item) => completed.push(item),
                    Err(fail) => failures.push(fail),
                }
            }

            if completed.is_empty() {
                if let Some((_, _, first_err)) = failures.into_iter().next() {
                    return Err(first_err);
                }
            } else {
                for (title, role, err) in failures {
                    completed.push(SubagentTaskResult {
                        title,
                        role,
                        content: format!(
                            "[Subagent unavailable after failover: {err}]"
                        ),
                        responder_display_name: "unavailable".into(),
                        model_id: "none".into(),
                        tok_per_sec: 0.0,
                        modified_files: Vec::new(),
                        routing_notes: Vec::new(),
                    });
                }
            }
            Ok(completed)
        })
    }

    fn escalate_to_coding_goal(
        &self,
        req: SubmitCodingGoalRequest,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
        Box::pin(async move { self.submit_coding_goal(req).await })
    }

    fn mesh_status(&self) -> BoxFuture<'_, Result<MeshStatusReport>> {
        Box::pin(async move {
            let (local_id, local_name) = self.mesh_port.local_node_identity()?;
            let candidates = self.mesh_port.list_worker_candidates().await?;
            let slots_snapshot: HashMap<NodeId, usize> = self
                .in_flight_slots
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let max_slots = self.max_slots_per_worker;

            let mut by_node: BTreeMap<String, MeshDeviceStatus> = BTreeMap::new();
            for cand in candidates {
                let node_key = cand.manifest.node_id.to_string();
                let in_flight = slots_snapshot
                    .get(&cand.manifest.node_id)
                    .copied()
                    .unwrap_or(0);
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
                        in_flight_slots: in_flight,
                        max_slots,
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
                            in_flight_slots: 0,
                            max_slots,
                        },
                    );
                }
            }

            Ok(MeshStatusReport {
                local_node_id: local_id.to_string(),
                local_display_name: local_name,
                devices: by_node.into_values().collect(),
                active_delegations: self.list_active_delegations(),
            })
        })
    }

    fn active_delegations(&self) -> Vec<ActiveDelegationView> {
        self.list_active_delegations()
    }

    fn local_node_identity(&self) -> Option<(String, String)> {
        self.mesh_port
            .local_node_identity()
            .ok()
            .map(|(id, name)| (id.to_string(), name))
    }

    fn revise_coding_goal(
        &self,
        req: RequestGoalRevision,
    ) -> BoxFuture<'_, Result<GoalDetailBundle>> {
        Box::pin(async move { self.request_revision(req).await })
    }

    fn run_queued_goals(&self) -> BoxFuture<'_, Result<usize>> {
        Box::pin(async move { self.start_queued_goals().await })
    }
}

struct SubagentProgressCtx {
    tx: tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>,
    call_id: String,
    subagent_index: usize,
    total_subagents: usize,
    title: String,
    role: AgentRole,
}

impl SubagentProgressCtx {
    fn base(&self, status: &str) -> SubagentProgressUpdate {
        SubagentProgressUpdate {
            call_id: self.call_id.clone(),
            subagent_index: self.subagent_index,
            total_subagents: self.total_subagents,
            title: self.title.clone(),
            role: self.role,
            status: status.into(),
            worker_display_name: None,
            model_id: None,
            tok_per_sec: None,
            duration_ms: None,
            tool_name: None,
            tool_detail: None,
            handoff_note: None,
            output_preview: None,
        }
    }

    fn emit_running(&self, worker: &str, model_id: Option<String>) {
        let mut ev = self.base("running");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = model_id;
        let _ = self.tx.send(ev);
    }

    fn emit_yielded(&self, from_worker: &str, reason: String) {
        let mut ev = self.base("yielded");
        ev.worker_display_name = Some(from_worker.to_string());
        ev.handoff_note = Some(format!("{from_worker} yielded ({reason}) → failing over"));
        let _ = self.tx.send(ev);
    }

    fn emit_failover(&self, from_worker: &str, reason: String) {
        let mut ev = self.base("yielded");
        ev.worker_display_name = Some(from_worker.to_string());
        ev.handoff_note = Some(format!("{from_worker} failed ({reason}) → failing over"));
        let _ = self.tx.send(ev);
    }

    fn emit_tool_call(
        &self,
        worker: &str,
        model_id: Option<String>,
        tool_name: &str,
        tool_detail: String,
    ) {
        let mut ev = self.base("tool_call");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = model_id;
        ev.tool_name = Some(tool_name.to_string());
        ev.tool_detail = Some(tool_detail);
        let _ = self.tx.send(ev);
    }

    fn emit_completed(
        &self,
        worker: &str,
        model_id: &str,
        tok_per_sec: f32,
        duration_ms: u64,
        output_preview: String,
    ) {
        let mut ev = self.base("completed");
        ev.worker_display_name = Some(worker.to_string());
        ev.model_id = Some(model_id.to_string());
        ev.tok_per_sec = Some(tok_per_sec);
        ev.duration_ms = Some(duration_ms);
        ev.output_preview = Some(output_preview);
        let _ = self.tx.send(ev);
    }

    fn emit_failed(&self, duration_ms: u64, error: String) {
        let mut ev = self.base("failed");
        ev.duration_ms = Some(duration_ms);
        ev.output_preview = Some(error);
        let _ = self.tx.send(ev);
    }
}

fn summarize_subagent_tool_args(tool_name: &str, args: &serde_json::Value) -> String {
    match tool_name {
        "read_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let start = args.get("start_line").and_then(|v| v.as_u64());
            let end = args.get("end_line").and_then(|v| v.as_u64());
            match (start, end) {
                (Some(s), Some(e)) => format!("{path} ({s}–{e})"),
                (Some(s), None) => format!("{path} (from line {s})"),
                _ => path.to_string(),
            }
        }
        "grep_search" => {
            let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            match args.get("path").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                Some(p) => format!("\"{q}\" in {p}"),
                None => format!("\"{q}\""),
            }
        }
        "list_dir" | "symbol_outline" | "edit_file" | "write_file" => args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or(".")
            .to_string(),
        "find_files" => args
            .get("pattern")
            .and_then(|v| v.as_str())
            .unwrap_or("*")
            .to_string(),
        _ => String::new(),
    }
}
