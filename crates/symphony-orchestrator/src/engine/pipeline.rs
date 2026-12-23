use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use symphony_core::domain::{
    AgentRole, ArtifactKind, Goal, GoalStatus, MessageRole, RegisteredWorkspace, TaskNode,
};
use symphony_core::{Result, SymphonyError};
use symphony_inference::{parse_xml_tool_calls, AgentChatMessage, ToolChatCompletionOutput};
use symphony_skills::{load_disabled_tools, SkillCatalog, ToolRegistry};
use tracing::{debug, info};
use uuid::Uuid;

use crate::agent_loop::{
    run_agent_loop, AgentLlmPort, AgentLoopConfig, AgentLoopContext, AgentLoopEvent,
};
use crate::packer::{
    build_task_packet, format_planner_prompts, format_researcher_prompts, select_relevant_files,
};
use crate::planner::parse_or_synthesize_plan;
use crate::rank_workers_for_role_with_load;

use super::{BoxFuture, OrchestratorEngine, WorkspaceExecPort};

impl OrchestratorEngine {
    pub(super) async fn drive_goal_pipeline(&self, goal_id: Uuid) -> Result<()> {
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

        // 1. Read-only workspace inspection directly against `ws.root_path`
        let ws_root = ws.root_path.clone();
        self.store.append_message(
            goal.id,
            None,
            MessageRole::Conductor,
            Some(conductor_id.clone()),
            format!(
                "Conductor `{conductor_name}` started read-only analysis and planning on `{}`.",
                ws.name
            ),
        )?;
        self.publish_bundle(goal.id).await;

        // 2. Snapshot workspace files & interfaces
        let snapshot = self
            .exec_port
            .snapshot_files(ws.clone(), ws_root.clone())
            .await?;

        let explicit_cmd_override = self
            .goal_overrides
            .read()
            .ok()
            .and_then(|m| m.get(&goal.id).cloned())
            .or_else(|| ws.test_command.clone());

        // 3. Stage 1: Researcher Subtask (read-only)
        let research_targets = select_relevant_files(
            &snapshot,
            &format!("{}\n{}", goal.title, goal.prompt),
            &[],
            4,
        );
        let research_files = self
            .exec_port
            .read_files(ws.clone(), ws_root.clone(), research_targets.clone())
            .await?;

        let research_packet = build_task_packet(
            AgentRole::Researcher,
            format!(
                "Summarize relevant modules and test contracts for: {}",
                goal.title
            ),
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

        let (res_sys, res_user) =
            format_researcher_prompts(&goal.title, &goal.prompt, &research_packet, &research_files);
        let research_loop = self
            .execute_agentic_task(
                &goal,
                &research_task,
                &ws,
                &ws_root,
                res_sys,
                res_user,
                None,
                true,
            )
            .await?;
        let research_brief = research_loop.final_content;

        // 4. Stage 2: Conductor Implementation Plan (read-only)
        let planner_packet = build_task_packet(
            AgentRole::Conductor,
            format!("Draft scoped implementation plan for '{}'", goal.title),
            vec![],
            &snapshot,
            explicit_cmd_override.as_deref(),
            vec![],
        );
        let planner_task = self.store.create_task(
            goal.id,
            Some(research_task.id),
            AgentRole::Conductor,
            "Plan scoped implementation steps",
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

        let mut plan_lines = Vec::with_capacity(planned_subtasks.len());
        for (idx, spec) in planned_subtasks.iter().enumerate() {
            let files_label = if spec.target_files.is_empty() {
                "unspecified".to_string()
            } else {
                spec.target_files.join(", ")
            };
            plan_lines.push(format!(
                "{}. **{}** (`{}`)\n   {}",
                idx + 1,
                spec.title,
                files_label,
                spec.instructions.trim()
            ));
        }

        let brief_markdown = format!(
            "### Read-Only Goal Plan: {}\n- **Workspace:** `{}`\n- **Planned Steps:** {}\n\n#### Implementation Plan\n{}\n\n#### Researcher Notes\n{}",
            goal.title,
            ws.name,
            planned_subtasks.len(),
            if plan_lines.is_empty() {
                "_No steps generated._".to_string()
            } else {
                plan_lines.join("\n")
            },
            research_brief.trim()
        );

        self.store.add_artifact(
            goal.id,
            Some(planner_task.id),
            ArtifactKind::SummaryBrief,
            "Read-Only Implementation Plan",
            Some(ws_root),
            None,
            &brief_markdown,
        )?;

        self.store
            .update_goal_status(goal.id, GoalStatus::ReadyForReview)?;
        self.store.append_message(
            goal.id,
            Some(planner_task.id),
            MessageRole::Conductor,
            Some(conductor_id),
            format!(
                "Completed read-only analysis and drafted {} implementation step(s).",
                planned_subtasks.len()
            ),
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
                        prompt_tokens: payload.prompt_tokens,
                        cached_prompt_tokens: None,
                        prefill_ms: payload.prefill_ms,
                        truncated: payload.truncated,
                    })
                })
            }
        }

        let catalog = SkillCatalog::discover(
            self.global_skills_dir.as_deref(),
            Some(std::path::Path::new(&workspace.root_path)),
        );
        let disabled_tools = self
            .global_skills_dir
            .as_deref()
            .map(load_disabled_tools)
            .unwrap_or_default();
        let mut registry = ToolRegistry::with_builtins_and_disabled(&disabled_tools);
        if let Some(tools_dir) = self
            .global_skills_dir
            .as_deref()
            .and_then(|d| d.parent())
            .map(|p| p.join("tools"))
        {
            let custom_catalog =
                symphony_skills::CustomToolCatalog::discover(&tools_dir, &disabled_tools);
            custom_catalog.sync_into_registry(&mut registry);
        }
        if let Some(ref mcp) = self.mcp_manager {
            mcp.sync_into_registry(&mut registry);
        }
        let (active_context_length, active_model_tier) = self
            .mesh_port
            .list_worker_candidates()
            .await
            .ok()
            .map(|candidates| {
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
                    if let Some(best) = candidates.iter().find(|c| &c.manifest.node_id == best_id) {
                        let ctx = if best.manifest.compute.context_length > 0 {
                            best.manifest.compute.context_length
                        } else {
                            8_192
                        };
                        let tier = (best.manifest.compute.param_billions > 0).then(|| {
                            symphony_core::domain::ModelTier::from_param_billions(
                                best.manifest.compute.param_billions,
                            )
                        });
                        return (ctx, tier);
                    }
                }
                let eligible: Vec<_> = candidates
                    .into_iter()
                    .filter(|c| {
                        c.manifest.compute.share_enabled
                            && c.manifest
                                .has_capability(symphony_core::domain::NodeCapability::Inference)
                    })
                    .collect();
                let ctx = eligible
                    .iter()
                    .map(|c| c.manifest.compute.context_length)
                    .filter(|&ctx| ctx > 0)
                    .max()
                    .unwrap_or(8_192);
                let tier = eligible
                    .iter()
                    .map(|c| c.manifest.compute.param_billions)
                    .filter(|&b| b > 0)
                    .max()
                    .map(symphony_core::domain::ModelTier::from_param_billions);
                (ctx, tier)
            })
            .unwrap_or((8_192, None));

        let cfg = AgentLoopConfig {
            role: task.role,
            max_turns,
            context_length: Some(active_context_length),
            model_tier: active_model_tier,
            read_only,
            goal_id: goal.id,
            task_id: Some(task.id),
            workspace: workspace.clone(),
            worktree_path: worktree_path.to_string(),
            include_xml_tool_guide: false,
            allow_web_tools: false,
            allow_git_push: false,
            trim_tools_to_skills: false,
            background_tool_grace_ms: None,
            trust_profile_override: None,
            approval_timeout_secs: None,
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
            AgentLoopContext {
                store: &self.store,
                exec_port,
                llm_port: &llm,
                tool_registry: &registry,
                skill_catalog: &catalog,
                mcp_manager: self.mcp_manager.as_ref(),
                delegation_port: None,
                approval_waiter: None,
                cancel_token: None,
            },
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
                AgentLoopEvent::ApprovalRequired { approval } => {
                    info!(
                        %goal_id,
                        %task_id,
                        approval_id = %approval.id,
                        tool = %approval.tool_name,
                        summary = %approval.summary,
                        "agent paused awaiting permission approval"
                    );
                }
            },
        )
        .await
    }
}
