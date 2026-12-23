use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::join_all;
use symphony_core::domain::{
    AgentRole, ArtifactKind, Goal, GoalStatus, MessageRole, RegisteredWorkspace, TaskNode,
    TaskStatus,
};
use symphony_core::{Result, SymphonyError};
use symphony_inference::{parse_xml_tool_calls, AgentChatMessage, ToolChatCompletionOutput};
use symphony_skills::{load_disabled_tools, SkillCatalog, ToolRegistry};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::agent_loop::{
    run_agent_loop, AgentLlmPort, AgentLoopConfig, AgentLoopContext, AgentLoopEvent,
};
use crate::packer::{
    build_task_packet, format_coder_prompts, format_planner_prompts, format_repair_prompts,
    format_researcher_prompts, select_relevant_files,
};
use crate::planner::parse_or_synthesize_plan;
use crate::rank_workers_for_role_with_load;

use super::{
    BoxFuture, OrchestratorEngine, WorkerCompletionPayload, WorkspaceExecPort,
    WorktreeWriteLockExecPort, DEFAULT_LEASE_TTL_SECS,
};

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

        // 1. Provision (or re-attach) isolated git worktree `.symphony/worktrees/goal-<id>`
        let provisioned = self
            .exec_port
            .provision_worktree(ws.clone(), goal.id)
            .await?;
        let wt_path = provisioned.worktree_path.clone();
        self.store
            .set_goal_worktree(goal.id, Some(&wt_path), Some(&provisioned.branch_name))?;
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
                        prompt_tokens: None,
                        prefill_ms: None,
                        truncated: false,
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
        let verifier_lease = self.store.acquire_task_lease(
            verifier_task.id,
            &conductor_id,
            DEFAULT_LEASE_TTL_SECS,
        )?;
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
