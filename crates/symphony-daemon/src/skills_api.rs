use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use symphony_core::domain::{
    AgentRole, CapabilityManifest, MessageRole, NodeCapability, RegisteredWorkspace,
    ToolInvocationRecord, WorkspaceMemory,
};
use symphony_core::{Result, SymphonyError};
use symphony_exec::{
    execute_exec_tool, ApplyChangesResult, DiscardWorktreeResult, MergeWorktreeResult,
    ToolExecutionOutput, VerificationReport, WorkspaceFileContent, WorkspaceSnapshot,
    WorktreeDiffSummary, WorktreeProvisionResult,
};
use symphony_inference::{
    AgentChatMessage, ChatTurnResponse, LocalInferenceRuntime, ToolChatCompletionOutput,
    XmlToolCallStreamFilter, DEFAULT_SYSTEM_PROMPT,
};
use symphony_orchestrator::{
    run_agent_loop_with_delegation, AgentLlmPort, AgentLoopConfig, AgentLoopEvent, BoxFuture,
    SubagentDelegationPort, WorkspaceExecPort,
};
use symphony_skills::{
    default_global_skills_dir, delete_custom_skill, save_custom_skill, McpClientManager,
    McpServerConfig, McpServerStatus, McpTransport, SkillCatalog, SkillDocument, SkillSummary,
    ToolDefinition, ToolRegistry,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::http_api::{DaemonChatSseEvent, DaemonHttpState, DeleteResponse};

/// Extended router state combining `DaemonHttpState` with the live `McpClientManager`.
#[derive(Clone)]
pub struct SkillsRouterState {
    pub daemon: DaemonHttpState,
    pub mcp: McpClientManager,
}

impl SkillsRouterState {
    pub fn from_daemon(daemon: DaemonHttpState) -> Self {
        let mcp = daemon.mesh.mcp_manager().clone();
        Self { daemon, mcp }
    }

    pub fn global_skills_dir(&self) -> PathBuf {
        default_global_skills_dir(&self.daemon.runtime.paths().data_dir)
    }

    pub fn discover_catalog(&self, workspace_id: Option<Uuid>) -> SkillCatalog {
        let gdir = self.global_skills_dir();
        let ws_root = workspace_id
            .and_then(|id| self.daemon.runtime.store().get_workspace(id).ok().flatten())
            .map(|w| PathBuf::from(w.root_path));
        SkillCatalog::discover(Some(&gdir), ws_root.as_deref())
    }

    pub fn build_tool_registry(&self) -> ToolRegistry {
        let mut reg = ToolRegistry::with_builtins();
        self.mcp.sync_into_registry(&mut reg);
        reg
    }
}

type ApiResult<T> = std::result::Result<Json<T>, (StatusCode, Json<Value>)>;

fn api_err(status: StatusCode, err: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(serde_json::json!({ "error": err.to_string() })),
    )
}

#[derive(Debug, Deserialize)]
pub struct ListSkillsQuery {
    pub workspace_id: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SaveSkillRequest {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpsertMcpServerRequest {
    pub name: String,
    pub transport: McpTransport,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct McpServerView {
    pub config: McpServerConfig,
    pub status: McpServerStatus,
}

pub async fn handle_list_skills(
    State(st): State<Arc<SkillsRouterState>>,
    Query(q): Query<ListSkillsQuery>,
) -> ApiResult<Vec<SkillSummary>> {
    let catalog = st.discover_catalog(q.workspace_id);
    Ok(Json(catalog.list_summaries()))
}

pub async fn handle_get_skill(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
    Query(q): Query<ListSkillsQuery>,
) -> ApiResult<SkillDocument> {
    let catalog = st.discover_catalog(q.workspace_id);
    let doc = catalog
        .get(&name)
        .cloned()
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("skill '{name}' not found")))?;
    Ok(Json(doc))
}

pub async fn handle_save_skill(
    State(st): State<Arc<SkillsRouterState>>,
    Json(req): Json<SaveSkillRequest>,
) -> ApiResult<SkillDocument> {
    let dir = st.global_skills_dir();
    let doc = save_custom_skill(&dir, &req.name, &req.content)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(doc))
}

pub async fn handle_delete_skill(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<DeleteResponse> {
    let dir = st.global_skills_dir();
    let deleted =
        delete_custom_skill(&dir, &name).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_list_tools(
    State(st): State<Arc<SkillsRouterState>>,
) -> ApiResult<Vec<ToolDefinition>> {
    let reg = st.build_tool_registry();
    Ok(Json(reg.list_all()))
}

pub async fn handle_list_mcp_servers(
    State(st): State<Arc<SkillsRouterState>>,
) -> ApiResult<Vec<McpServerView>> {
    let configs = st.mcp.list_configs();
    let statuses = st.mcp.list_statuses();
    let views = configs
        .into_iter()
        .map(|cfg| {
            let status = statuses
                .iter()
                .find(|s| s.name == cfg.name)
                .cloned()
                .unwrap_or(McpServerStatus {
                    name: cfg.name.clone(),
                    enabled: cfg.enabled,
                    connected: false,
                    tools_count: 0,
                    last_error: None,
                });
            McpServerView {
                config: cfg,
                status,
            }
        })
        .collect();
    Ok(Json(views))
}

pub async fn handle_upsert_mcp_server(
    State(st): State<Arc<SkillsRouterState>>,
    Json(req): Json<UpsertMcpServerRequest>,
) -> ApiResult<McpServerView> {
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "MCP server name cannot be empty",
        ));
    }
    let transport_json =
        serde_json::to_string(&req.transport).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    st.daemon
        .runtime
        .store()
        .upsert_mcp_server(&name, &transport_json, req.enabled)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let cfg = McpServerConfig {
        name: name.clone(),
        transport: req.transport,
        enabled: req.enabled,
    };
    st.mcp.upsert_config(cfg.clone());
    let status = st
        .mcp
        .refresh_server(&name)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(McpServerView {
        config: cfg,
        status,
    }))
}

pub async fn handle_delete_mcp_server(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<DeleteResponse> {
    let _ = st.mcp.remove_config(&name);
    let deleted = st
        .daemon
        .runtime
        .store()
        .delete_mcp_server(&name)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

pub async fn handle_refresh_mcp_server(
    State(st): State<Arc<SkillsRouterState>>,
    Path(name): Path<String>,
) -> ApiResult<McpServerStatus> {
    let status = st
        .mcp
        .refresh_server(&name)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(status))
}

pub async fn handle_list_goal_tool_invocations(
    State(st): State<Arc<SkillsRouterState>>,
    Path(goal_id): Path<Uuid>,
) -> ApiResult<Vec<ToolInvocationRecord>> {
    let list = st
        .daemon
        .runtime
        .store()
        .list_tool_invocations_for_goal(goal_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(list))
}

pub async fn handle_list_workspace_memories(
    State(st): State<Arc<SkillsRouterState>>,
    Path(workspace_id): Path<Uuid>,
) -> ApiResult<Vec<WorkspaceMemory>> {
    let list = st
        .daemon
        .runtime
        .store()
        .list_workspace_memories(workspace_id, None)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(list))
}

pub async fn handle_delete_workspace_memory(
    State(st): State<Arc<SkillsRouterState>>,
    Path((_workspace_id, memory_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<DeleteResponse> {
    let deleted = st
        .daemon
        .runtime
        .store()
        .delete_workspace_memory(memory_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(DeleteResponse { deleted }))
}

/// Runs a multi-turn Workspace Chat Agent turn (for `agent_mode` = `"plan"` or `"agent"`)
/// streaming live `TextDelta`, `SkillLoaded`, `ToolStart`, and `ToolEnd` SSE events.
#[allow(clippy::too_many_arguments)]
pub async fn run_workspace_chat_agent_turn(
    st: Arc<SkillsRouterState>,
    goal_id: Uuid,
    workspace: RegisteredWorkspace,
    prompt: String,
    model_id_hint: Option<String>,
    thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    read_only: bool,
    tx: Option<mpsc::UnboundedSender<DaemonChatSseEvent>>,
) -> Result<ChatTurnResponse> {
    let delegation_port: Arc<dyn SubagentDelegationPort> =
        Arc::new(st.daemon.mesh.orchestrator());
    run_workspace_chat_agent_turn_with_delegation(
        st.daemon.runtime.clone(),
        st.mcp.clone(),
        Some(delegation_port),
        goal_id,
        workspace,
        prompt,
        model_id_hint,
        thinking_level,
        read_only,
        tx,
    )
    .await
}

/// Runtime-direct variant used by both `symphony-daemon` HTTP handlers and Tauri's embedded fallback.
#[allow(clippy::too_many_arguments)]
pub async fn run_workspace_chat_agent_turn_with_runtime(
    runtime: LocalInferenceRuntime,
    mcp: McpClientManager,
    goal_id: Uuid,
    workspace: RegisteredWorkspace,
    prompt: String,
    model_id_hint: Option<String>,
    thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    read_only: bool,
    tx: Option<mpsc::UnboundedSender<DaemonChatSseEvent>>,
) -> Result<ChatTurnResponse> {
    run_workspace_chat_agent_turn_with_delegation(
        runtime,
        mcp,
        None,
        goal_id,
        workspace,
        prompt,
        model_id_hint,
        thinking_level,
        read_only,
        tx,
    )
    .await
}

/// Full runtime-direct variant accepting an optional `SubagentDelegationPort` so Workspace Chat
/// can fan out `delegate_subtasks` across connected LAN devices or escalate to Autonomous Coding Goals.
#[allow(clippy::too_many_arguments)]
pub async fn run_workspace_chat_agent_turn_with_delegation(
    runtime: LocalInferenceRuntime,
    mcp: McpClientManager,
    delegation_port: Option<Arc<dyn SubagentDelegationPort>>,
    goal_id: Uuid,
    workspace: RegisteredWorkspace,
    prompt: String,
    model_id_hint: Option<String>,
    thinking_level: Option<symphony_core::domain::ThinkingLevel>,
    read_only: bool,
    tx: Option<mpsc::UnboundedSender<DaemonChatSseEvent>>,
) -> Result<ChatTurnResponse> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err(SymphonyError::Validation("chat prompt cannot be empty".into()));
    }

    runtime.ensure_model_ready(model_id_hint.as_deref()).await?;

    let cfg = runtime.node_config()?;
    let user_msg = runtime.store().append_message(
        goal_id,
        None,
        MessageRole::User,
        Some(cfg.node_id.clone()),
        trimmed,
    )?;

    let history_raw = runtime.store().list_messages_for_goal(goal_id)?;
    let mut history: Vec<AgentChatMessage> = Vec::new();
    for m in history_raw.into_iter().filter(|m| m.id != user_msg.id) {
        match m.sender_role {
            MessageRole::User => history.push(AgentChatMessage::user(m.content)),
            MessageRole::Conductor | MessageRole::Worker => {
                // Merge consecutive assistant messages (e.g. persisted intermediate prose
                // between tool batches) so strict chat templates never see adjacent
                // assistant turns.
                if let Some(last) = history.last_mut().filter(|msg| msg.role == "assistant") {
                    if let Some(existing) = last.content.as_mut() {
                        if !existing.is_empty() && !m.content.is_empty() {
                            existing.push_str("\n\n");
                        }
                        existing.push_str(&m.content);
                    } else {
                        last.content = Some(m.content);
                    }
                } else {
                    history.push(AgentChatMessage::assistant(m.content));
                }
            }
            MessageRole::System => {
                let trimmed_sys = m.content.trim();
                if !trimmed_sys.is_empty() {
                    history.push(AgentChatMessage::user(format!(
                        "[System Notice] {trimmed_sys}"
                    )));
                }
            }
        }
    }

    struct LocalChatLlmAdapter {
        runtime: LocalInferenceRuntime,
        thinking_level: Option<symphony_core::domain::ThinkingLevel>,
        cancel_token: tokio_util::sync::CancellationToken,
        tx: Option<mpsc::UnboundedSender<DaemonChatSseEvent>>,
    }

    impl AgentLlmPort for LocalChatLlmAdapter {
        fn complete_turn<'a>(
            &'a self,
            messages: Vec<AgentChatMessage>,
            openai_tools: Vec<Value>,
        ) -> BoxFuture<'a, Result<ToolChatCompletionOutput>> {
            Box::pin(async move {
                self.runtime.sync_thermal_throttle();
                let tx_delta = self.tx.clone();
                let xml_filter = Arc::new(std::sync::Mutex::new(XmlToolCallStreamFilter::new()));
                let xml_filter_cb = Arc::clone(&xml_filter);
                let out = self
                    .runtime
                    .supervisor()
                    .stream_chat_completion_with_tools_and_thinking(
                        &messages,
                        Some(&openai_tools),
                        Some(0.2),
                        self.thinking_level,
                        Some(self.cancel_token.clone()),
                        move |delta| {
                            let filtered = xml_filter_cb
                                .lock()
                                .map(|mut f| f.push(delta))
                                .unwrap_or_else(|_| delta.to_string());
                            if !filtered.is_empty() {
                                if let Some(ref s) = tx_delta {
                                    let _ = s.send(DaemonChatSseEvent::Delta { delta: filtered });
                                }
                            }
                        },
                    )
                    .await?;
                if let Ok(mut f) = xml_filter.lock() {
                    let tail = f.flush();
                    if !tail.is_empty() {
                        if let Some(ref s) = self.tx {
                            let _ = s.send(DaemonChatSseEvent::Delta { delta: tail });
                        }
                    }
                }
                let _ = self
                    .runtime
                    .store()
                    .update_model_benchmark(&out.model_id, out.tok_per_sec);
                Ok(out)
            })
        }
    }

    struct LocalChatExecPort {
        manifest: CapabilityManifest,
    }

    impl WorkspaceExecPort for LocalChatExecPort {
        fn provision_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<WorktreeProvisionResult>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn snapshot_files(&self, _ws: RegisteredWorkspace, _wt: String) -> BoxFuture<'_, Result<WorkspaceSnapshot>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn read_files(&self, _ws: RegisteredWorkspace, _wt: String, _p: Vec<String>) -> BoxFuture<'_, Result<Vec<WorkspaceFileContent>>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn apply_coder_output(&self, _ws: RegisteredWorkspace, _wt: String, _o: String) -> BoxFuture<'_, Result<ApplyChangesResult>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn run_verification(&self, _ws: RegisteredWorkspace, _wt: String, _c: Option<String>) -> BoxFuture<'_, Result<VerificationReport>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn capture_diff_and_checkpoint(&self, _ws: RegisteredWorkspace, _wt: String, _m: String) -> BoxFuture<'_, Result<WorktreeDiffSummary>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn merge_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid, _t: String) -> BoxFuture<'_, Result<MergeWorktreeResult>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn discard_worktree(&self, _ws: RegisteredWorkspace, _g: Uuid) -> BoxFuture<'_, Result<DiscardWorktreeResult>> {
            Box::pin(async { Err(SymphonyError::Exec("unsupported in chat exec adapter".into())) })
        }
        fn execute_tool(
            &self,
            workspace: RegisteredWorkspace,
            worktree_path: String,
            tool_name: String,
            arguments: Value,
        ) -> BoxFuture<'_, Result<ToolExecutionOutput>> {
            let manifest = self.manifest.clone();
            Box::pin(async move {
                execute_exec_tool(
                    &manifest,
                    std::path::Path::new(&workspace.root_path),
                    std::path::Path::new(&worktree_path),
                    &tool_name,
                    &arguments,
                )
                .await
            })
        }
    }

    let hw = runtime.hardware_profile();
    let mut caps = cfg.capabilities.clone();
    if !caps.contains(&NodeCapability::CodeExec) && read_only {
        // Read-only Plan mode is safe to inspect registered local workspaces.
        caps.push(NodeCapability::CodeExec);
    }
    let manifest = CapabilityManifest {
        node_id: cfg.node_id.clone(),
        display_name: cfg.display_name.clone(),
        os: hw.os,
        arch: hw.arch,
        state: runtime.idle_status().state,
        power: symphony_core::domain::PowerTelemetry {
            on_ac: true,
            battery_pct: 100,
            thermal: symphony_core::domain::ThermalStatus::Nominal,
            battery_temp_c: None,
            silicon_temp_c: None,
            gpu_temp_c: None,
        },
        compute: symphony_core::domain::ComputeTelemetry {
            share_enabled: cfg.idle_policy.share_enabled,
            loaded_model: runtime.supervisor().status().await.loaded_model_id,
            param_billions: 0,
            context_length: runtime
                .supervisor()
                .status()
                .await
                .context_length
                .unwrap_or(8_192),
            bench_tok_per_sec: runtime
                .supervisor()
                .status()
                .await
                .last_tok_per_sec
                .unwrap_or(0.0),
            free_mem_mb: hw.usable_mem_mb,
        },
        capabilities: caps,
    };

    let (cancel_token, _cancel_guard) = runtime.begin_goal_turn(goal_id);
    let exec_port: Arc<dyn WorkspaceExecPort> = Arc::new(LocalChatExecPort { manifest });
    let llm_port = LocalChatLlmAdapter {
        runtime: runtime.clone(),
        thinking_level,
        cancel_token,
        tx: tx.clone(),
    };
    let mut registry = ToolRegistry::with_builtins();
    mcp.sync_into_registry(&mut registry);
    let gdir = default_global_skills_dir(&runtime.paths().data_dir);
    let catalog = SkillCatalog::discover(
        Some(&gdir),
        Some(std::path::Path::new(&workspace.root_path)),
    );

    let active_context_length = runtime
        .supervisor()
        .status()
        .await
        .context_length
        .unwrap_or(8_192);

    let loop_cfg = AgentLoopConfig {
        role: if read_only {
            AgentRole::Researcher
        } else {
            AgentRole::Coder
        },
        max_turns: None,
        context_length: Some(active_context_length),
        read_only,
        goal_id,
        task_id: None,
        workspace: workspace.clone(),
        worktree_path: workspace.root_path.clone(),
        include_xml_tool_guide: true,
        allow_web_tools: cfg.allow_web_tools,
        allow_git_push: cfg.allow_git_push,
        trim_tools_to_skills: false,
        background_tool_grace_ms: None,
    };

    let sys_prompt = if read_only {
        format!(
            "{DEFAULT_SYSTEM_PROMPT}\nYou are in Plan mode inside the registered workspace `{}` (`{}`). Use your read-only tools and skills to inspect the codebase, research requirements, and produce a clear, actionable implementation plan without modifying any files.",
            workspace.name, workspace.root_path
        )
    } else {
        format!(
            "{DEFAULT_SYSTEM_PROMPT}\nYou are operating in Agent mode inside the registered workspace `{}` (`{}`). Use your tools and skills to inspect code, verify answers, and complete tasks autonomously.",
            workspace.name, workspace.root_path
        )
    };

    let tx_ev = tx.clone();
    let store_ev = runtime.store().clone();
    let node_id_ev = cfg.node_id.clone();
    let res = run_agent_loop_with_delegation(
        &loop_cfg,
        &sys_prompt,
        trimmed,
        history,
        runtime.store(),
        &exec_port,
        &llm_port,
        &registry,
        &catalog,
        Some(&mcp),
        delegation_port,
        move |ev| {
            if let AgentLoopEvent::TextDelta { ref delta } = ev {
                // Already streamed token-by-token inside LocalChatLlmAdapter::complete_turn.
                // Persist non-empty intermediate prose immediately so its timestamp interleaves
                // chronologically with surrounding tool invocations in saved chat history.
                let trimmed_prose = delta.trim();
                if !trimmed_prose.is_empty() {
                    let _ = store_ev.append_message(
                        goal_id,
                        None,
                        MessageRole::Conductor,
                        Some(node_id_ev.clone()),
                        trimmed_prose,
                    );
                }
            }
            if let Some(ref sender) = tx_ev {
                match ev {
                    AgentLoopEvent::TextDelta { .. } => {}
                    AgentLoopEvent::SkillLoaded { skill_name, scope } => {
                        let _ = sender.send(DaemonChatSseEvent::SkillLoaded { skill_name, scope });
                    }
                    AgentLoopEvent::ToolStart {
                        turn,
                        call_id,
                        tool_name,
                        arguments,
                    } => {
                        let _ = sender.send(DaemonChatSseEvent::ToolStart {
                            turn,
                            call_id,
                            tool_name,
                            arguments,
                        });
                    }
                    AgentLoopEvent::ToolEnd {
                        turn,
                        call_id,
                        tool_name,
                        success,
                        duration_ms,
                        output_preview,
                        modified_files,
                    } => {
                        let _ = sender.send(DaemonChatSseEvent::ToolEnd {
                            turn,
                            call_id,
                            tool_name,
                            success,
                            duration_ms,
                            output_preview,
                            modified_files,
                        });
                    }
                    AgentLoopEvent::ToolBackgrounded {
                        turn,
                        call_id,
                        job_id,
                        tool_name,
                    } => {
                        let _ = sender.send(DaemonChatSseEvent::ToolBackgrounded {
                            turn,
                            call_id,
                            job_id,
                            tool_name,
                        });
                    }
                    AgentLoopEvent::BackgroundJobCompleted {
                        job_id,
                        tool_name,
                        success,
                        duration_ms,
                        output_preview,
                        modified_files,
                    } => {
                        let _ = sender.send(DaemonChatSseEvent::BackgroundJobCompleted {
                            job_id,
                            tool_name,
                            success,
                            duration_ms,
                            output_preview,
                            modified_files,
                        });
                    }
                }
            }
        },
    )
    .await?;

    let assistant_msg = runtime.store().append_message(
        goal_id,
        None,
        MessageRole::Conductor,
        Some(cfg.node_id.clone()),
        &res.final_content,
    )?;

    Ok(ChatTurnResponse {
        goal_id,
        user_message: user_msg,
        assistant_message: assistant_msg,
        tokens_generated: res.tokens_generated,
        tok_per_sec: res.tok_per_sec,
        model_id: res.model_id,
        routed_node_id: Some(cfg.node_id.to_string()),
        routed_display_name: Some(cfg.display_name),
    })
}
