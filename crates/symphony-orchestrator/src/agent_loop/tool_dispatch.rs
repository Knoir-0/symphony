use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};
use symphony_core::domain::{
    AgentRole, GoalQuestionInput, NodeCapability, QuestionOption, RegisteredWorkspace,
};
use symphony_core::permissions::{
    FileAction, GitAction, MemoryAction, OrchestrationAction, PermissionApprovalInput,
    PermissionApprovalStatus, PermissionDecision, PermissionMatcher, PermissionPolicy,
    PermissionRule, PermissionScopeLevel, PolicyEvaluation, PolicyPreset, ToolInvocation,
    WebAction,
};
use symphony_core::SymphonyStore;
use symphony_exec::ToolExecutionOutput;
use symphony_inference::ToolCallRequest;
use symphony_skills::{McpClientManager, SkillCatalog};
use uuid::Uuid;

use crate::engine::{
    ActiveDelegationView, RequestGoalRevision, SubmitCodingGoalRequest, WorkspaceExecPort,
};

use super::background_jobs::strip_background_arg;
use super::context::{
    normalize_rel_path, parse_target_file_spec, render_subagent_user_prompt, strip_think_blocks,
    tool_output_context_char_limit, SUBAGENT_MAX_TARGET_FILES, SUBAGENT_TARGET_FILE_MAX_LINES,
};
use super::{
    AgentLoopConfig, AgentLoopEvent, MeshDeviceStatus, MeshStatusReport, SubagentAttachedFile,
    SubagentDelegationPort, SubagentProgressUpdate, SubagentTaskSpec, MAX_DELEGATED_SUBTASKS,
};

#[allow(clippy::too_many_arguments)]
pub(super) async fn dispatch_single_tool<F>(
    config: &AgentLoopConfig,
    call: &ToolCallRequest,
    allowed_tool_names: &HashSet<String>,
    policy: &PermissionPolicy,
    approved_once_calls: &HashSet<String>,
    store: &SymphonyStore,
    exec_port: &Arc<dyn WorkspaceExecPort>,
    skill_catalog: &SkillCatalog,
    mcp_manager: Option<&McpClientManager>,
    delegation_port: Option<&Arc<dyn SubagentDelegationPort>>,
    loaded_skills: &mut Vec<String>,
    approval_paused: &mut bool,
    on_event: &mut F,
) -> ToolExecutionOutput
where
    F: FnMut(AgentLoopEvent) + Send,
{
    let started = Instant::now();
    if let Some(err_msg) = call.malformed_args_error() {
        return ToolExecutionOutput::err(&call.name, err_msg, 0);
    }
    let (canon_name, canon_args) =
        symphony_skills::normalize_legacy_tool_call(&call.name, &call.arguments);
    if !allowed_tool_names.contains(&canon_name) {
        return ToolExecutionOutput::err(
            &call.name,
            format!(
                "tool '{}' is not permitted for role {:?} (read_only={})",
                call.name, config.role, config.read_only
            ),
            0,
        );
    }

    let sig_key = approval_call_signature(&canon_name, &canon_args);
    if !approved_once_calls.contains(&call.id) && !approved_once_calls.contains(&sig_key) {
        let eval = evaluate_tool_call(policy, config.role, &canon_name, &canon_args);
        match eval.decision {
            PermissionDecision::Allow => {}
            PermissionDecision::Deny => {
                return ToolExecutionOutput::err(
                    &call.name,
                    format!("Permission denied: {}", eval.reason),
                    0,
                );
            }
            PermissionDecision::Ask => {
                let summary = summarize_tool_call_for_approval(&canon_name, &canon_args);
                match store.insert_permission_approval(
                    config.goal_id,
                    &PermissionApprovalInput {
                        call_id: call.id.clone(),
                        tool_name: canon_name.clone(),
                        arguments: canon_args.clone(),
                        summary: summary.clone(),
                        reason: eval.reason.clone(),
                        suggested_rule: eval.suggested_rule.clone(),
                    },
                ) {
                    Ok(approval) => {
                        let approval_id = approval.id;
                        *approval_paused = true;
                        on_event(AgentLoopEvent::ApprovalRequired { approval });
                        return ToolExecutionOutput::ok(
                            &call.name,
                            format!(
                                "Action `{summary}` requires user approval (approval_id={approval_id}). Pausing turn until approved or denied."
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    }
                    Err(e) => {
                        return ToolExecutionOutput::err(
                            &call.name,
                            format!("failed to queue permission approval: {e}"),
                            started.elapsed().as_millis() as u64,
                        );
                    }
                }
            }
        }
    }

    match canon_name.as_str() {
        "ask_user" => {
            let Some(raw_questions) = call.arguments.get("questions").and_then(Value::as_array)
            else {
                return ToolExecutionOutput::err(
                    "ask_user",
                    "missing required 'questions' array",
                    started.elapsed().as_millis() as u64,
                );
            };
            if raw_questions.is_empty() || raw_questions.len() > 5 {
                return ToolExecutionOutput::err(
                    "ask_user",
                    "questions array must contain between 1 and 5 items",
                    started.elapsed().as_millis() as u64,
                );
            }
            let mut parsed = Vec::with_capacity(raw_questions.len());
            for (idx, item) in raw_questions.iter().enumerate() {
                let Some(q_text) = item
                    .get("question")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err(
                        "ask_user",
                        format!("questions[{idx}].question must be a non-empty string"),
                        started.elapsed().as_millis() as u64,
                    );
                };
                let multi_select = item
                    .get("multi_select")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut options = Vec::new();
                if let Some(raw_opts) = item.get("options").and_then(Value::as_array) {
                    for opt in raw_opts.iter().take(8) {
                        if let Some(s) = opt.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            options.push(QuestionOption {
                                label: s.to_string(),
                                description: None,
                            });
                        } else if let Some(label) = opt
                            .get("label")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            let description = opt
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned);
                            options.push(QuestionOption {
                                label: label.to_string(),
                                description,
                            });
                        }
                    }
                }
                parsed.push(GoalQuestionInput {
                    question: q_text.to_string(),
                    multi_select,
                    options,
                });
            }

            match store.insert_goal_questions(config.goal_id, &parsed) {
                Ok(created) => ToolExecutionOutput::ok(
                    "ask_user",
                    format!(
                        "Queued {} blocking question(s) for the user. Pausing turn until answered.",
                        created.len()
                    ),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "ask_user",
                    format!("failed to queue questions: {e}"),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "load_skill" => {
            let name = call
                .arguments
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if let Some(doc) = skill_catalog.get(name) {
                if !doc.enabled {
                    return ToolExecutionOutput::err(
                        "load_skill",
                        format!("skill '{name}' is disabled"),
                        started.elapsed().as_millis() as u64,
                    );
                }
                if !loaded_skills.contains(&doc.name) {
                    loaded_skills.push(doc.name.clone());
                }
                on_event(AgentLoopEvent::SkillLoaded {
                    skill_name: doc.name.clone(),
                    scope: format!("{:?}", doc.scope).to_lowercase(),
                });
                ToolExecutionOutput::ok(
                    "load_skill",
                    format!(
                        "# Skill: {}\n{}\n\n{}",
                        doc.name, doc.description, doc.instructions
                    ),
                    started.elapsed().as_millis() as u64,
                )
            } else {
                ToolExecutionOutput::err(
                    "load_skill",
                    format!("skill '{name}' not found in catalog"),
                    started.elapsed().as_millis() as u64,
                )
            }
        }
        "memory" => {
            let action = call
                .arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            match action {
                "save" => {
                    let key = call
                        .arguments
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let content = call
                        .arguments
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let scope = call
                        .arguments
                        .get("scope")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("conversation");
                    let tags: Vec<String> = call
                        .arguments
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(ToString::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    if key.is_empty() || content.is_empty() {
                        return ToolExecutionOutput::err(
                            "memory",
                            "memory save requires non-empty 'key' and 'content'",
                            0,
                        );
                    }
                    match scope {
                        "conversation" => match store.upsert_conversation_memory(
                            config.goal_id,
                            key,
                            content,
                            tags,
                        ) {
                            Ok(mem) => ToolExecutionOutput::ok(
                                "memory",
                                format!(
                                    "Saved conversation working memory `{}` ({}).",
                                    mem.key, mem.id
                                ),
                                started.elapsed().as_millis() as u64,
                            ),
                            Err(e) => ToolExecutionOutput::err(
                                "memory",
                                e.to_string(),
                                started.elapsed().as_millis() as u64,
                            ),
                        },
                        "workspace" => match store.upsert_workspace_memory(
                            config.workspace.id,
                            key,
                            content,
                            tags,
                        ) {
                            Ok(mem) => ToolExecutionOutput::ok(
                                "memory",
                                format!("Saved workspace memory `{}` ({}).", mem.key, mem.id),
                                started.elapsed().as_millis() as u64,
                            ),
                            Err(e) => ToolExecutionOutput::err(
                                "memory",
                                e.to_string(),
                                started.elapsed().as_millis() as u64,
                            ),
                        },
                        other => ToolExecutionOutput::err(
                            "memory",
                            format!(
                                "invalid scope '{other}': expected 'conversation' or 'workspace'"
                            ),
                            0,
                        ),
                    }
                }
                "recall" => {
                    let mut out = execute_recall_memory(
                        store,
                        config.workspace.id,
                        config.goal_id,
                        &call.arguments,
                    );
                    out.tool_name = "memory".to_string();
                    out
                }
                "delete" => {
                    if config.read_only {
                        return ToolExecutionOutput::err(
                            "memory",
                            "memory delete is disabled in read-only / Plan mode",
                            0,
                        );
                    }
                    let key = call
                        .arguments
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let scope = call
                        .arguments
                        .get("scope")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("conversation");
                    if key.is_empty() {
                        return ToolExecutionOutput::err(
                            "memory",
                            "memory delete requires a non-empty 'key'",
                            0,
                        );
                    }
                    match scope {
                        "conversation" => {
                            match store.delete_conversation_memory_by_key(config.goal_id, key) {
                                Ok(true) => ToolExecutionOutput::ok(
                                    "memory",
                                    format!("Deleted conversation working memory `{key}`."),
                                    started.elapsed().as_millis() as u64,
                                ),
                                Ok(false) => ToolExecutionOutput::ok(
                                    "memory",
                                    format!(
                                        "No conversation working memory found with key `{key}`."
                                    ),
                                    started.elapsed().as_millis() as u64,
                                ),
                                Err(e) => ToolExecutionOutput::err(
                                    "memory",
                                    e.to_string(),
                                    started.elapsed().as_millis() as u64,
                                ),
                            }
                        }
                        "workspace" => {
                            match store.delete_workspace_memory_by_key(config.workspace.id, key) {
                                Ok(true) => ToolExecutionOutput::ok(
                                    "memory",
                                    format!("Deleted workspace memory `{key}`."),
                                    started.elapsed().as_millis() as u64,
                                ),
                                Ok(false) => ToolExecutionOutput::ok(
                                    "memory",
                                    format!("No workspace memory found with key `{key}`."),
                                    started.elapsed().as_millis() as u64,
                                ),
                                Err(e) => ToolExecutionOutput::err(
                                    "memory",
                                    e.to_string(),
                                    started.elapsed().as_millis() as u64,
                                ),
                            }
                        }
                        other => ToolExecutionOutput::err(
                            "memory",
                            format!(
                                "invalid scope '{other}': expected 'conversation' or 'workspace'"
                            ),
                            0,
                        ),
                    }
                }
                other => ToolExecutionOutput::err(
                    "memory",
                    format!("unsupported memory action '{other}'; use save, recall, or delete"),
                    0,
                ),
            }
        }
        "symphony_status" => {
            execute_symphony_status(store, config, delegation_port, &call.arguments).await
        }
        "delegate_subtasks" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "delegate_subtasks",
                    "mesh subagent delegation is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            execute_delegate_subtasks(
                Arc::clone(port),
                Arc::clone(exec_port),
                config.workspace.clone(),
                config.worktree_path.clone(),
                strip_background_arg(&call.arguments),
                config.context_length,
                config.read_only,
                false,
                call.id.clone(),
                None,
            )
            .await
        }
        "manage_goal" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "manage_goal",
                    "autonomous goal management is not enabled in this session",
                    started.elapsed().as_millis() as u64,
                );
            };
            let action = call
                .arguments
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            match action {
                "escalate" => {
                    let title = call
                        .arguments
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let prompt = call
                        .arguments
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if title.is_empty() || prompt.is_empty() {
                        return ToolExecutionOutput::err(
                            "manage_goal",
                            "manage_goal escalate requires non-empty 'title' and 'prompt'",
                            started.elapsed().as_millis() as u64,
                        );
                    }
                    let test_command_override = call
                        .arguments
                        .get("test_command_override")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let queue_only = call
                        .arguments
                        .get("queue_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);

                    match port
                        .escalate_to_coding_goal(SubmitCodingGoalRequest {
                            workspace_id: config.workspace.id,
                            title: title.clone(),
                            prompt,
                            test_command_override,
                            queue_only,
                        })
                        .await
                    {
                        Ok(bundle) => ToolExecutionOutput::ok(
                            "manage_goal",
                            format!(
                                "Created Autonomous Coding Goal `{}` (id: `{}`, status: `{:?}`) on workspace `{}`. The Conductor will plan the Task DAG, distribute subtasks across connected devices, verify tests in an isolated git worktree, and surface the diff in Review Queue.",
                                bundle.goal.title,
                                bundle.goal.id,
                                bundle.goal.status,
                                config.workspace.name
                            ),
                            started.elapsed().as_millis() as u64,
                        ),
                        Err(e) => ToolExecutionOutput::err(
                            "manage_goal",
                            e.to_string(),
                            started.elapsed().as_millis() as u64,
                        ),
                    }
                }
                "revise" => {
                    let raw_id = call
                        .arguments
                        .get("goal_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let Ok(goal_id) = Uuid::parse_str(raw_id) else {
                        return ToolExecutionOutput::err(
                            "manage_goal",
                            format!("invalid or missing 'goal_id' UUID: '{raw_id}'"),
                            started.elapsed().as_millis() as u64,
                        );
                    };
                    let revision_prompt = call
                        .arguments
                        .get("revision_prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if revision_prompt.is_empty() {
                        return ToolExecutionOutput::err(
                            "manage_goal",
                            "manage_goal revise requires a non-empty 'revision_prompt'",
                            started.elapsed().as_millis() as u64,
                        );
                    }
                    let test_command_override = call
                        .arguments
                        .get("test_command_override")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());

                    match port
                        .revise_coding_goal(RequestGoalRevision {
                            goal_id,
                            revision_prompt,
                            test_command_override,
                        })
                        .await
                    {
                        Ok(bundle) => ToolExecutionOutput::ok(
                            "manage_goal",
                            format!(
                                "Started revision cycle on coding goal `{}` (id: `{}`, status: `{:?}`). The Conductor will re-run planning, edits, and verification inside the goal's existing git worktree.",
                                bundle.goal.title, bundle.goal.id, bundle.goal.status
                            ),
                            started.elapsed().as_millis() as u64,
                        ),
                        Err(e) => ToolExecutionOutput::err(
                            "manage_goal",
                            e.to_string(),
                            started.elapsed().as_millis() as u64,
                        ),
                    }
                }
                "run_queued" => match port.run_queued_goals().await {
                    Ok(0) => ToolExecutionOutput::ok(
                        "manage_goal",
                        "No coding goals are currently in Queued status.",
                        started.elapsed().as_millis() as u64,
                    ),
                    Ok(n) => ToolExecutionOutput::ok(
                        "manage_goal",
                        format!(
                            "Started {n} queued coding goal(s). Use `symphony_status` (`scope: \"goals\"`) to monitor progress."
                        ),
                        started.elapsed().as_millis() as u64,
                    ),
                    Err(e) => ToolExecutionOutput::err(
                        "manage_goal",
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    ),
                },
                other => ToolExecutionOutput::err(
                    "manage_goal",
                    format!(
                        "unsupported manage_goal action '{other}'; use escalate, revise, or run_queued"
                    ),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        mcp_name if mcp_name.starts_with("mcp__") => {
            let rest = &mcp_name[5..];
            let Some((server, tool)) = rest.split_once("__") else {
                return ToolExecutionOutput::err(
                    mcp_name,
                    "invalid MCP tool name; expected mcp__<server>__<tool>",
                    0,
                );
            };
            let Some(mgr) = mcp_manager else {
                return ToolExecutionOutput::err(
                    mcp_name,
                    "MCP client manager is not enabled on this host",
                    0,
                );
            };
            match mgr.call_tool(server, tool, &call.arguments).await {
                Ok(out) => {
                    ToolExecutionOutput::ok(mcp_name, out, started.elapsed().as_millis() as u64)
                }
                Err(e) => ToolExecutionOutput::err(
                    mcp_name,
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        _ => {
            match exec_port
                .execute_tool(
                    config.workspace.clone(),
                    config.worktree_path.clone(),
                    canon_name.clone(),
                    if canon_args.is_null() {
                        json!({})
                    } else {
                        canon_args
                    },
                )
                .await
            {
                Ok(out) => out,
                Err(e) => ToolExecutionOutput::err(
                    &call.name,
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
    }
}

/// Builds the active [`PermissionPolicy`] for a session from its preset, persisted global &
/// workspace rules, legacy opt-in flags, and any previously approved session grants.
/// Also returns the set of `ApprovedOnce` call IDs / signatures that may execute without re-prompting.
pub(super) fn build_session_permission_policy(
    config: &AgentLoopConfig,
    store: &SymphonyStore,
) -> (PermissionPolicy, HashSet<String>) {
    let preset = if config.read_only {
        PolicyPreset::Plan
    } else if config.task_id.is_some() {
        PolicyPreset::AutonomousGoal
    } else {
        PolicyPreset::Agent
    };

    let persisted = store
        .list_permission_rules(Some(config.workspace.id))
        .unwrap_or_default();
    let mut global_rules = Vec::new();
    let mut workspace_rules = Vec::new();
    for rule in persisted {
        match rule.scope {
            PermissionScopeLevel::Global => global_rules.push(rule),
            PermissionScopeLevel::Workspace => workspace_rules.push(rule),
            _ => {}
        }
    }

    let now = chrono::Utc::now();
    let mut session_rules = Vec::new();
    if config.allow_web_tools {
        session_rules.push(PermissionRule {
            id: Uuid::nil(),
            scope: PermissionScopeLevel::Session,
            workspace_id: Some(config.workspace.id),
            matcher: PermissionMatcher::Web {
                actions: vec![],
                domain_glob: None,
            },
            decision: PermissionDecision::Allow,
            description: Some("web tools enabled for this session".into()),
            created_at: now,
            updated_at: now,
        });
    }
    if config.allow_git_push && !config.read_only {
        session_rules.push(PermissionRule {
            id: Uuid::nil(),
            scope: PermissionScopeLevel::Session,
            workspace_id: Some(config.workspace.id),
            matcher: PermissionMatcher::Git {
                actions: vec![GitAction::Push, GitAction::CreatePr],
                target_glob: None,
            },
            decision: PermissionDecision::Allow,
            description: Some("git remote push/PR enabled for this session".into()),
            created_at: now,
            updated_at: now,
        });
    }

    let mut approved_once_calls = HashSet::new();
    if let Ok(approvals) = store.list_permission_approvals(config.goal_id) {
        for appr in approvals {
            match appr.status {
                PermissionApprovalStatus::ApprovedOnce => {
                    approved_once_calls.insert(appr.call_id.clone());
                    approved_once_calls
                        .insert(approval_call_signature(&appr.tool_name, &appr.arguments));
                }
                PermissionApprovalStatus::ApprovedSession => {
                    if let Some(matcher) = appr.suggested_rule {
                        session_rules.push(PermissionRule {
                            id: appr.id,
                            scope: PermissionScopeLevel::Session,
                            workspace_id: Some(config.workspace.id),
                            matcher,
                            decision: PermissionDecision::Allow,
                            description: Some("approved for this session".into()),
                            created_at: appr.created_at,
                            updated_at: appr.resolved_at.unwrap_or(appr.created_at),
                        });
                    } else {
                        approved_once_calls
                            .insert(approval_call_signature(&appr.tool_name, &appr.arguments));
                    }
                }
                _ => {}
            }
        }
    }

    let trust_profile = store
        .get_trust_profile(Some(config.workspace.id))
        .map(|s| s.effective_profile)
        .unwrap_or_default();

    let policy = PermissionPolicy::from_preset(preset)
        .with_trust_profile(trust_profile)
        .with_rules(global_rules, workspace_rules, session_rules);
    (policy, approved_once_calls)
}

pub(super) fn approval_call_signature(canon_name: &str, canon_args: &Value) -> String {
    format!(
        "{canon_name}:{}",
        serde_json::to_string(canon_args).unwrap_or_default()
    )
}

pub(super) fn summarize_tool_call_for_approval(canon_name: &str, canon_args: &Value) -> String {
    match canon_name {
        "run_shell" => {
            let cmd = canon_args
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            format!("run_shell: {cmd}")
        }
        "file" => {
            let action = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let path = canon_args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("?");
            if action == "move" {
                let dst = canon_args
                    .get("dest_path")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                format!("file move: {path} -> {dst}")
            } else {
                format!("file {action}: {path}")
            }
        }
        "git" => {
            let action = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("?");
            format!("git {action}")
        }
        "web_search" => {
            let q = canon_args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("web_search: {q}")
        }
        "fetch_url" => {
            let url = canon_args.get("url").and_then(Value::as_str).unwrap_or("");
            format!("fetch_url: {url}")
        }
        other => other.to_string(),
    }
}

/// Evaluates a canonical tool call against the active [`PermissionPolicy`] and agent role.
pub(super) fn evaluate_tool_call(
    policy: &PermissionPolicy,
    role: AgentRole,
    canon_name: &str,
    canon_args: &Value,
) -> PolicyEvaluation {
    let is_writer_role = matches!(role, AgentRole::Conductor | AgentRole::Coder);

    match canon_name {
        "run_shell" => {
            let cmd = canon_args
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("");
            symphony_exec::evaluate_shell_command(policy, cmd)
        }
        "file" => {
            let action_str = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("read");
            let path = canon_args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let action = match action_str {
                "read" => FileAction::Read,
                "write" => FileAction::Write,
                "edit" => FileAction::Edit,
                "delete" => FileAction::Delete,
                "move" => {
                    if !is_writer_role {
                        return PolicyEvaluation {
                            decision: PermissionDecision::Deny,
                            matched_rule_id: None,
                            reason: format!("file move is not permitted for role {role:?}"),
                            suggested_rule: None,
                        };
                    }
                    let dest = canon_args
                        .get("dest_path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    return policy.evaluate(&ToolInvocation::FileMove {
                        from_path: path,
                        to_path: dest,
                    });
                }
                other => {
                    return PolicyEvaluation {
                        decision: PermissionDecision::Deny,
                        matched_rule_id: None,
                        reason: format!("unsupported file action '{other}'"),
                        suggested_rule: None,
                    };
                }
            };
            if !action.is_read_only() && !is_writer_role {
                return PolicyEvaluation {
                    decision: PermissionDecision::Deny,
                    matched_rule_id: None,
                    reason: format!(
                        "file {} is not permitted for role {role:?}",
                        action.as_str()
                    ),
                    suggested_rule: None,
                };
            }
            policy.evaluate(&ToolInvocation::File { action, path })
        }
        "list_dir" => {
            let path = canon_args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_string();
            policy.evaluate(&ToolInvocation::File {
                action: FileAction::List,
                path,
            })
        }
        "find_files" | "grep_search" => {
            let path = canon_args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_string();
            policy.evaluate(&ToolInvocation::File {
                action: FileAction::Search,
                path,
            })
        }
        "git" => {
            let action_str = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("status");
            let action = match action_str {
                "status" => GitAction::Status,
                "diff" => GitAction::Diff,
                "show" => GitAction::Show,
                "log" => GitAction::Log,
                "blame" => GitAction::Blame,
                "commit" => GitAction::Commit,
                "push" => GitAction::Push,
                "create_pr" => GitAction::CreatePr,
                other => {
                    return PolicyEvaluation {
                        decision: PermissionDecision::Deny,
                        matched_rule_id: None,
                        reason: format!("unsupported git action '{other}'"),
                        suggested_rule: None,
                    };
                }
            };
            if !action.is_read_only() && !is_writer_role {
                return PolicyEvaluation {
                    decision: PermissionDecision::Deny,
                    matched_rule_id: None,
                    reason: format!("git {} is not permitted for role {role:?}", action.as_str()),
                    suggested_rule: None,
                };
            }
            let target = canon_args
                .get("remote")
                .or_else(|| canon_args.get("branch"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            policy.evaluate(&ToolInvocation::Git { action, target })
        }
        "web_search" => policy.evaluate(&ToolInvocation::Web {
            action: WebAction::Search,
            domain: None,
        }),
        "fetch_url" => {
            let domain = canon_args
                .get("url")
                .and_then(Value::as_str)
                .and_then(extract_url_host);
            policy.evaluate(&ToolInvocation::Web {
                action: WebAction::Fetch,
                domain,
            })
        }
        "memory" => {
            let action = match canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("recall")
            {
                "save" => MemoryAction::Save,
                "delete" => MemoryAction::Delete,
                _ => MemoryAction::Recall,
            };
            let scope = canon_args
                .get("scope")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            policy.evaluate(&ToolInvocation::Memory { action, scope })
        }
        "symphony_status" => policy.evaluate(&ToolInvocation::Orchestration {
            action: OrchestrationAction::Status,
        }),
        "delegate_subtasks" => policy.evaluate(&ToolInvocation::Orchestration {
            action: OrchestrationAction::Delegate,
        }),
        "manage_goal" => policy.evaluate(&ToolInvocation::Orchestration {
            action: OrchestrationAction::ManageGoal,
        }),
        other if other.starts_with("mcp__") => {
            let rest = &other[5..];
            let (server, tool) = rest.split_once("__").unwrap_or((rest, ""));
            policy.evaluate(&ToolInvocation::Mcp {
                server: server.to_string(),
                tool: tool.to_string(),
            })
        }
        other => policy.evaluate(&ToolInvocation::Tool {
            name: other.to_string(),
        }),
    }
}

fn extract_url_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host_port = without_scheme.split('/').next()?;
    let host = host_port.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

pub(super) async fn execute_symphony_status(
    store: &SymphonyStore,
    config: &AgentLoopConfig,
    delegation_port: Option<&Arc<dyn SubagentDelegationPort>>,
    args: &Value,
) -> ToolExecutionOutput {
    let scope = args
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut out = match scope {
        "mesh" => {
            let Some(port) = delegation_port else {
                return ToolExecutionOutput::err(
                    "symphony_status",
                    "mesh status inspection is not enabled in this session",
                    0,
                );
            };
            execute_get_mesh_status(Arc::clone(port), args).await
        }
        "goals" => execute_get_goal_status(store, config, delegation_port.map(Arc::as_ref), args),
        "workspace" => {
            execute_get_workspace_context(store, config, delegation_port.map(Arc::as_ref), args)
        }
        other => ToolExecutionOutput::err(
            "symphony_status",
            format!("unsupported symphony_status scope '{other}'; use mesh, workspace, or goals"),
            0,
        ),
    };
    out.tool_name = "symphony_status".to_string();
    out
}

pub(super) fn execute_recall_memory(
    store: &SymphonyStore,
    workspace_id: Uuid,
    goal_id: Uuid,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let query = arguments.get("query").and_then(Value::as_str);
    let scope = arguments
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");

    let (include_conv, include_ws) = match scope {
        "all" => (true, true),
        "conversation" => (true, false),
        "workspace" => (false, true),
        other => {
            return ToolExecutionOutput::err(
                "recall_memory",
                format!("invalid scope '{other}': expected 'all', 'conversation', or 'workspace'"),
                0,
            );
        }
    };

    let mut sections: Vec<String> = Vec::new();
    if include_conv {
        match store.list_conversation_memories(goal_id, query) {
            Ok(mems) if !mems.is_empty() => {
                let lines = mems
                    .iter()
                    .map(|m| format!("- `{}`: {}", m.key, m.content))
                    .collect::<Vec<_>>()
                    .join("\n");
                sections.push(format!("Conversation Working Memory:\n{lines}"));
            }
            Ok(_) => {}
            Err(e) => {
                return ToolExecutionOutput::err(
                    "recall_memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                );
            }
        }
    }

    if include_ws {
        match store.list_workspace_memories(workspace_id, query) {
            Ok(mems) if !mems.is_empty() => {
                let lines = mems
                    .iter()
                    .map(|m| format!("- `{}`: {}", m.key, m.content))
                    .collect::<Vec<_>>()
                    .join("\n");
                sections.push(format!("Workspace Memory:\n{lines}"));
            }
            Ok(_) => {}
            Err(e) => {
                return ToolExecutionOutput::err(
                    "recall_memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                );
            }
        }
    }

    if sections.is_empty() {
        let msg = match scope {
            "conversation" => "No conversation working memories found.",
            "workspace" => "No workspace memories found.",
            _ => "No conversation or workspace memories found.",
        };
        return ToolExecutionOutput::ok("recall_memory", msg, started.elapsed().as_millis() as u64);
    }

    ToolExecutionOutput::ok(
        "recall_memory",
        sections.join("\n\n"),
        started.elapsed().as_millis() as u64,
    )
}

/// Builds the static, cache-stable Mesh Orchestration rules injected into `messages[0]` whenever
/// delegation/orchestration tools are enabled. Contains zero live peer telemetry so the system
/// prompt prefix stays byte-identical across turns.
pub(super) fn build_static_orchestration_guidance(
    allowed_tool_names: &HashSet<String>,
    read_only: bool,
) -> Option<String> {
    let can_delegate = allowed_tool_names.contains("delegate_subtasks");
    let can_escalate = !read_only && allowed_tool_names.contains("manage_goal");
    if !can_delegate && !can_escalate {
        return None;
    }

    let mut lines: Vec<String> = Vec::new();
    if allowed_tool_names.contains("symphony_status") {
        lines.push(
            "- Live Fleet Checks: Call `symphony_status` (`scope: \"mesh\"`) when checking live LAN peer availability before fanning out parallel work."
                .to_string(),
        );
    }
    if can_delegate {
        let write_hint = if read_only {
            ""
        } else {
            " For `role: \"coder\"` subtasks that should create or edit files directly on disk, pass `\"allow_writes\": true` and declare disjoint `target_files` (including new file paths to create) so the subagent receives `write_file`/`edit_file` instead of read-only tools."
        };
        lines.push(format!(
            "- Subagent Delegation (`delegate_subtasks`): When remote peers are ready, proactively fan out self-contained subagents in parallel across independent files, crates, modules, or analysis angles (up to 24 per call, automatically paced across available peers; attach `target_files`, and pass `\"background\": true` to keep inspecting locally in parallel). When running solo (no remote peers online), handle small reads locally and use a focused local `role: \"researcher\"` subtask only for noisy multi-file exploration that would bloat the main context.{write_hint}"
        ));
    }
    if can_escalate {
        lines.push(
            "- Autonomous Coding Goals (`manage_goal`): For substantial multi-file implementations, cross-module refactors, or feature builds that benefit from an isolated git worktree, parallel Task DAG execution, automated verification tests, and Review Queue diff approval, proactively escalate with `manage_goal` (`action: \"escalate\"`) rather than performing a long risky edit chain directly in chat. For follow-up fixes to an existing goal, inspect it with `symphony_status` (`scope: \"goals\"`) and iterate via `manage_goal` (`action: \"revise\"`)."
                .to_string(),
        );
    }

    Some(format!("Mesh Orchestration:\n{}", lines.join("\n")))
}

/// Builds the volatile per-turn live mesh fleet snapshot injected into the current tail user turn
/// (`<turn_context>`) rather than `messages[0]`, preserving KV cache prefix reuse across turns.
pub(super) fn build_live_mesh_snapshot(
    mesh_report: Option<&MeshStatusReport>,
    allowed_tool_names: &HashSet<String>,
    read_only: bool,
    skip_mesh_playbook_hint: bool,
) -> Option<String> {
    let can_delegate = allowed_tool_names.contains("delegate_subtasks");
    let can_escalate = !read_only && allowed_tool_names.contains("manage_goal");
    if !can_delegate && !can_escalate {
        return None;
    }

    let mut lines: Vec<String> = Vec::new();
    let mut ready_remote_count: Option<usize> = None;
    let mut online_remote_count: Option<usize> = None;

    if let Some(report) = mesh_report {
        let remote_online: Vec<&MeshDeviceStatus> = report
            .devices
            .iter()
            .filter(|d| d.node_id != report.local_node_id && d.online)
            .collect();
        let remote_ready: Vec<&MeshDeviceStatus> = remote_online
            .iter()
            .copied()
            .filter(|d| d.available_for_work && d.in_flight_slots < d.max_slots.max(1))
            .collect();

        ready_remote_count = Some(remote_ready.len());
        online_remote_count = Some(remote_online.len());

        if !remote_ready.is_empty() {
            let summary: Vec<String> = remote_ready
                .iter()
                .take(4)
                .map(|d| {
                    let mut specs: Vec<String> = Vec::new();
                    if let Some(m) = d.loaded_model.as_deref().filter(|s| !s.is_empty()) {
                        specs.push(m.to_string());
                    }
                    if d.context_length > 0 {
                        specs.push(format!("{} ctx", d.context_length));
                    }
                    if d.bench_tok_per_sec > 0.0 {
                        specs.push(format!("{:.1} tok/s", d.bench_tok_per_sec));
                    }
                    match d.peer_profile.as_ref() {
                        Some(prof) if prof.completed_turns > 0 => {
                            if let Some(ms) = prof.ema_prefill_ms.filter(|&m| m >= 1_000.0) {
                                specs.push(format!("~{:.0}s prefill", ms / 1000.0));
                            }
                            let disrupt = prof.disruption_rate();
                            if prof.total_attempts() >= 2 && disrupt >= 0.25 {
                                specs.push(format!("{:.0}% yields/errs", disrupt * 100.0));
                            }
                            let trunc = prof.truncation_rate();
                            if prof.completed_turns >= 2 && trunc >= 0.25 {
                                specs.push(format!("{:.0}% trunc", trunc * 100.0));
                            }
                        }
                        _ => {
                            specs.push("uncalibrated".to_string());
                        }
                    }
                    if specs.is_empty() {
                        d.display_name.clone()
                    } else {
                        format!("{} ({})", d.display_name, specs.join(", "))
                    }
                })
                .collect();
            let more = if remote_ready.len() > 4 {
                format!(" +{} more", remote_ready.len() - 4)
            } else {
                String::new()
            };
            lines.push(format!(
                "Live Mesh Fleet: {} remote peer(s) idle and ready right now ({}{}).",
                remote_ready.len(),
                summary.join(", "),
                more
            ));
            let has_uncalibrated_peer = remote_ready.iter().any(|d| {
                d.peer_profile
                    .as_ref()
                    .map(|p| p.completed_turns == 0)
                    .unwrap_or(true)
            });
            if has_uncalibrated_peer {
                lines.push(
                    "- Uncalibrated Peer Probing: For any `uncalibrated` remote peer, send 1 small canary subtask first (a single <=200-line slice with a short structured response) to measure its real prefill/decode speed and accuracy before fanning out a large batch.".to_string(),
                );
            }
            let has_edge_peer = remote_ready.iter().any(|d| {
                (d.context_length > 0 && d.context_length <= 12_288)
                    || (d.bench_tok_per_sec > 0.0 && d.bench_tok_per_sec < 15.0)
                    || d.peer_profile
                        .as_ref()
                        .and_then(|p| p.ema_prefill_ms)
                        .is_some_and(|ms| ms >= 15_000.0)
            });
            if has_edge_peer {
                lines.push(
                    "- Edge/Mobile Peer Sizing: Small-context (`<= 12K` ctx) or slower (`< 15 tok/s`) peers run best on focused, chunked subtasks (1–2 small files, short structured output capped to <=10 lines, no essays) so they finish cleanly before thermal limits. For files >200 lines, split into line-ranged `target_files` with ~15-line overlap across chunk boundaries (e.g. `script.js:1-200`, `script.js:186-399`) and avoid bundling large unrelated CSS/asset files. Prefer concrete checklist/invariant checks (e.g. \"verify units/bounds in each loop and give a 1-line check per function\") over open-ended \"find bugs or say NO BUGS\" prompts, which bias small models to rubber-stamp clean verdicts.".to_string(),
                );
            }
        } else if !remote_online.is_empty() {
            lines.push(format!(
                "Live Mesh Fleet: {} remote peer(s) online, currently busy or not sharing compute (call `symphony_status` with `scope: \"mesh\"` to re-check).",
                remote_online.len()
            ));
        } else {
            lines.push(
                "Live Mesh Fleet: No remote peers are currently online (local node only)."
                    .to_string(),
            );
        }
    }

    if can_delegate
        && matches!(
            (ready_remote_count, online_remote_count),
            (Some(0), Some(0))
        )
    {
        lines.push(
            "- Current Mode: Local node only — handle small reads locally and reserve `delegate_subtasks` for isolated `role: \"researcher\"` exploration.".to_string(),
        );
    }

    if !skip_mesh_playbook_hint {
        lines.push(
            "- Playbook: For complex multi-step coordination, call `load_skill` with `mesh-delegation` to load the full Mesh Orchestration Playbook."
                .to_string(),
        );
    }

    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n"))
}

/// Executes the `get_mesh_status` tool, formatting connected/paired LAN devices, telemetry,
/// slot utilization, and active delegations in a compact, LLM-friendly report.
pub(super) async fn execute_get_mesh_status(
    port: Arc<dyn SubagentDelegationPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let include_offline = arguments
        .get("include_offline")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    match port.mesh_status().await {
        Ok(report) => {
            let online_count = report.devices.iter().filter(|d| d.online).count();
            let available_count = report
                .devices
                .iter()
                .filter(|d| d.online && d.available_for_work)
                .count();
            let offline_count = report.devices.len().saturating_sub(online_count);

            let mut out = format!(
                "Local Node: {} (`{}`)\nConnected Mesh Devices: {} online ({} available for idle inference), {} offline paired\n",
                report.local_display_name,
                report.local_node_id,
                online_count,
                available_count,
                offline_count,
            );

            let shown: Vec<&MeshDeviceStatus> = report
                .devices
                .iter()
                .filter(|d| include_offline || d.online)
                .collect();

            if shown.is_empty() {
                out.push_str("\nNo paired mesh devices found.\n");
            } else {
                out.push_str("\nDevices:\n");
                for dev in shown {
                    let status_tag = if !dev.online {
                        "OFFLINE"
                    } else if dev.available_for_work {
                        "ONLINE · AVAILABLE"
                    } else {
                        "ONLINE · BUSY/UNAVAILABLE"
                    };
                    out.push_str(&format!(
                        "- {} (`{}`) [{}]",
                        dev.display_name, dev.node_id, status_tag
                    ));
                    if dev.online {
                        if let Some(plat) = dev.platform {
                            out.push_str(&format!(" | {}", plat.display_label()));
                        }
                        if let Some(state) = dev.state {
                            out.push_str(&format!(" | state={state:?}"));
                        }
                        let model_str = match (&dev.loaded_model, dev.has_cached_models) {
                            (Some(m), _) => {
                                if dev.param_billions > 0 {
                                    format!(
                                        "{m} ({}B, {} ctx, {:.1} tok/s)",
                                        dev.param_billions,
                                        dev.context_length,
                                        dev.bench_tok_per_sec
                                    )
                                } else {
                                    format!(
                                        "{m} ({} ctx, {:.1} tok/s)",
                                        dev.context_length, dev.bench_tok_per_sec
                                    )
                                }
                            }
                            (None, true) => "none loaded (cached models available)".to_string(),
                            (None, false) => "none".to_string(),
                        };
                        out.push_str(&format!("\n  model: {model_str}"));

                        let caps: Vec<&str> = dev
                            .capabilities
                            .iter()
                            .map(|c| match c {
                                NodeCapability::Inference => "inference",
                                NodeCapability::CodeExec => "code_exec",
                                NodeCapability::LanModelCache => "lan_model_cache",
                            })
                            .collect();
                        let caps_str = if caps.is_empty() {
                            "none".to_string()
                        } else {
                            caps.join(", ")
                        };

                        let power_str = match (dev.on_ac, dev.battery_pct) {
                            (Some(true), Some(pct)) => format!("AC ({pct}%)"),
                            (Some(true), None) => "AC".to_string(),
                            (Some(false), Some(pct)) => format!("Battery ({pct}%)"),
                            (Some(false), None) => "Battery".to_string(),
                            _ => "unknown".to_string(),
                        };
                        let thermal_str =
                            match (dev.thermal, dev.peak_silicon_temp_c, dev.battery_temp_c) {
                                (Some(t), Some(si), Some(bat)) => {
                                    format!("{t:?} ({si:.1}°C, battery {bat:.1}°C)")
                                }
                                (Some(t), Some(si), None) => format!("{t:?} ({si:.1}°C)"),
                                (Some(t), None, Some(bat)) => format!("{t:?} (battery {bat:.1}°C)"),
                                (Some(t), None, None) => format!("{t:?}"),
                                _ => "unknown".to_string(),
                            };
                        out.push_str(&format!(
                            "\n  share_enabled={} | caps=[{}] | free_mem={} MB | power={} | thermal={} | slots={}/{}",
                            dev.share_enabled,
                            caps_str,
                            dev.free_mem_mb,
                            power_str,
                            thermal_str,
                            dev.in_flight_slots,
                            dev.max_slots,
                        ));
                        let profile_str = match dev.peer_profile.as_ref() {
                            Some(prof) if prof.completed_turns > 0 => {
                                let decode = prof
                                    .ema_decode_tok_per_sec
                                    .map(|v| format!("{v:.1} tok/s decode"))
                                    .unwrap_or_else(|| "decode n/a".into());
                                let prefill = prof
                                    .ema_prefill_ms
                                    .map(|ms| {
                                        if ms >= 1_000.0 {
                                            format!("{:.1}s prefill", ms / 1000.0)
                                        } else {
                                            format!("{ms:.0}ms prefill")
                                        }
                                    })
                                    .unwrap_or_else(|| "prefill n/a".into());
                                format!(
                                    "{} turns ({decode}, {prefill}, {} yields, {} truncated, {} errs)",
                                    prof.completed_turns,
                                    prof.yield_count,
                                    prof.truncation_count,
                                    prof.error_count
                                )
                            }
                            Some(prof) if prof.total_attempts() > 0 => {
                                format!(
                                    "uncalibrated (0 completed, {} yields, {} errs)",
                                    prof.yield_count, prof.error_count
                                )
                            }
                            _ => "uncalibrated (no completed turns yet)".to_string(),
                        };
                        out.push_str(&format!("\n  history: {profile_str}"));
                    }
                    out.push('\n');
                }
            }

            if !report.active_delegations.is_empty() {
                out.push_str("\nActive Worker Delegations:\n");
                for del in &report.active_delegations {
                    out.push_str(&format!(
                        "- Goal `{}` ({}) / Task `{}` ({:?}) -> {} ({}) | handoffs={}\n",
                        del.goal_title,
                        del.goal_id,
                        del.task_title,
                        del.role,
                        del.worker_display_name,
                        if del.is_remote_worker {
                            "remote"
                        } else {
                            "local"
                        },
                        del.yield_handoffs,
                    ));
                }
            }

            ToolExecutionOutput::ok("get_mesh_status", out, started.elapsed().as_millis() as u64)
        }
        Err(e) => ToolExecutionOutput::err(
            "get_mesh_status",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

/// Executes the `get_goal_status` tool by inspecting coding goals in SQLite and enriching with
/// live active delegations from `SubagentDelegationPort` when available.
pub(super) fn execute_get_goal_status(
    store: &SymphonyStore,
    config: &AgentLoopConfig,
    delegation_port: Option<&dyn SubagentDelegationPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let active_delegations = delegation_port
        .map(SubagentDelegationPort::active_delegations)
        .unwrap_or_default();

    if let Some(raw_id) = arguments
        .get("goal_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Ok(goal_id) = Uuid::parse_str(raw_id) else {
            return ToolExecutionOutput::err(
                "get_goal_status",
                format!("invalid 'goal_id' UUID: '{raw_id}'"),
                started.elapsed().as_millis() as u64,
            );
        };
        return match store.get_goal_bundle(goal_id) {
            Ok(Some(bundle)) => {
                let g = &bundle.goal;
                let mut out = format!(
                    "Coding Goal: {} (`{}`)\nStatus: {:?}\nWorkspace: {}\nBranch: {}\nWorktree: {}\nConductor: {}\nUpdated: {}\n",
                    g.title,
                    g.id,
                    g.status,
                    bundle
                        .workspace
                        .as_ref()
                        .map(|w| format!("{} (`{}`)", w.name, w.id))
                        .or_else(|| g.workspace_id.map(|id| id.to_string()))
                        .unwrap_or_else(|| "none".into()),
                    g.branch_name.as_deref().unwrap_or("none"),
                    g.worktree_path.as_deref().unwrap_or("none"),
                    g.conductor_node_id
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "unassigned".into()),
                    g.updated_at.to_rfc3339(),
                );

                if !bundle.tasks.is_empty() {
                    out.push_str(&format!("\nTask DAG ({} task(s)):\n", bundle.tasks.len()));
                    for t in &bundle.tasks {
                        let worker = t
                            .assigned_node_id
                            .as_ref()
                            .map(|id| format!(" | worker={id}"))
                            .unwrap_or_default();
                        let retries = if t.retry_count > 0 {
                            format!(" | retries={}", t.retry_count)
                        } else {
                            String::new()
                        };
                        out.push_str(&format!(
                            "- [{:?}] {:?}: {} (`{}`){}{}\n",
                            t.status, t.role, t.title, t.id, worker, retries
                        ));
                    }
                }

                let goal_delegations: Vec<&ActiveDelegationView> = active_delegations
                    .iter()
                    .filter(|d| d.goal_id == goal_id)
                    .collect();
                if !goal_delegations.is_empty() {
                    out.push_str("\nActive Delegations:\n");
                    for del in goal_delegations {
                        out.push_str(&format!(
                            "- {} ({:?}) on {} ({}) | handoffs={}\n",
                            del.task_title,
                            del.role,
                            del.worker_display_name,
                            if del.is_remote_worker {
                                "remote"
                            } else {
                                "local"
                            },
                            del.yield_handoffs
                        ));
                    }
                }

                if !bundle.artifacts.is_empty() {
                    out.push_str("\nRecent Artifacts:\n");
                    for art in bundle.artifacts.iter().rev().take(4) {
                        let preview: String = art.content_preview.chars().take(320).collect();
                        out.push_str(&format!(
                            "- [{:?}] {}: {}\n",
                            art.kind,
                            art.title,
                            preview.replace('\n', " ")
                        ));
                    }
                }

                let recent_notes: Vec<_> = bundle
                    .messages
                    .iter()
                    .filter(|m| {
                        matches!(
                            m.sender_role,
                            symphony_core::domain::MessageRole::System
                                | symphony_core::domain::MessageRole::Conductor
                        )
                    })
                    .rev()
                    .take(4)
                    .collect();
                if !recent_notes.is_empty() {
                    out.push_str("\nRecent Conductor/System Messages:\n");
                    for msg in recent_notes.into_iter().rev() {
                        let preview: String = msg.content.chars().take(280).collect();
                        out.push_str(&format!(
                            "- [{:?}] {}\n",
                            msg.sender_role,
                            preview.replace('\n', " ")
                        ));
                    }
                }

                ToolExecutionOutput::ok(
                    "get_goal_status",
                    out,
                    started.elapsed().as_millis() as u64,
                )
            }
            Ok(None) => ToolExecutionOutput::err(
                "get_goal_status",
                format!("coding goal '{goal_id}' not found"),
                started.elapsed().as_millis() as u64,
            ),
            Err(e) => ToolExecutionOutput::err(
                "get_goal_status",
                e.to_string(),
                started.elapsed().as_millis() as u64,
            ),
        };
    }

    let all_workspaces = arguments
        .get("all_workspaces")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 30) as usize;

    match store.list_coding_goals() {
        Ok(goals) => {
            let filtered: Vec<_> = goals
                .into_iter()
                .filter(|g| all_workspaces || g.workspace_id == Some(config.workspace.id))
                .take(limit)
                .collect();

            if filtered.is_empty() {
                let scope = if all_workspaces {
                    "any workspace".to_string()
                } else {
                    format!("workspace `{}`", config.workspace.name)
                };
                return ToolExecutionOutput::ok(
                    "get_goal_status",
                    format!("No autonomous coding goals found for {scope}."),
                    started.elapsed().as_millis() as u64,
                );
            }

            let mut out = format!(
                "Autonomous Coding Goals ({} shown{}):\n",
                filtered.len(),
                if all_workspaces {
                    " across all workspaces"
                } else {
                    " for current workspace"
                }
            );
            for g in filtered {
                let branch = g.branch_name.as_deref().unwrap_or("none");
                let del_count = active_delegations
                    .iter()
                    .filter(|d| d.goal_id == g.id)
                    .count();
                let active_note = if del_count > 0 {
                    format!(" | active_delegations={del_count}")
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "- [{:?}] {} (`{}`) | branch={} | updated={}{}\n",
                    g.status,
                    g.title,
                    g.id,
                    branch,
                    g.updated_at.to_rfc3339(),
                    active_note
                ));
            }
            ToolExecutionOutput::ok("get_goal_status", out, started.elapsed().as_millis() as u64)
        }
        Err(e) => ToolExecutionOutput::err(
            "get_goal_status",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

/// Executes the `get_workspace_context` tool, surfacing current workspace configuration,
/// `code_exec` host locality, active worktree path, and other registered workspaces.
pub(super) fn execute_get_workspace_context(
    store: &SymphonyStore,
    config: &AgentLoopConfig,
    delegation_port: Option<&dyn SubagentDelegationPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let include_all = arguments
        .get("include_all_workspaces")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let local_ident = delegation_port.and_then(SubagentDelegationPort::local_node_identity);
    let ws = &config.workspace;

    let exec_locality = match (&ws.owner_node_id, &local_ident) {
        (None, _) => "local".to_string(),
        (Some(owner), Some((local_id, _))) if owner.as_str() == local_id.as_str() => {
            format!("local (`{owner}`)")
        }
        (Some(owner), _) => {
            let label = ws.owner_display_name.as_deref().unwrap_or("remote peer");
            format!("remote: {label} (`{owner}`)")
        }
    };

    let mut out = format!(
        "Current Workspace: {} (`{}`)\nRoot Path: `{}`\nActive Worktree Path: `{}`{}\nDefault Branch: `{}`\nConfigured Test Command: {}\ncode_exec Host: {}\n",
        ws.name,
        ws.id,
        ws.root_path,
        config.worktree_path,
        if config.worktree_path != ws.root_path {
            " (isolated worktree)"
        } else {
            ""
        },
        ws.default_branch,
        ws.test_command
            .as_deref()
            .map(|c| format!("`{c}`"))
            .unwrap_or_else(|| "(auto-detect)".into()),
        exec_locality,
    );

    if include_all {
        if let Ok(all) = store.list_workspaces() {
            let others: Vec<_> = all.into_iter().filter(|w| w.id != ws.id).collect();
            if !others.is_empty() {
                out.push_str(&format!(
                    "\nOther Registered Workspaces ({}):\n",
                    others.len()
                ));
                for other in others {
                    let owner = other
                        .owner_display_name
                        .as_deref()
                        .or_else(|| other.owner_node_id.as_ref().map(|id| id.as_str()))
                        .unwrap_or("local");
                    out.push_str(&format!(
                        "- {} (`{}`) | branch=`{}` | host={} | path=`{}`\n",
                        other.name, other.id, other.default_branch, owner, other.root_path
                    ));
                }
            }
        }
    }

    ToolExecutionOutput::ok(
        "get_workspace_context",
        out,
        started.elapsed().as_millis() as u64,
    )
}

/// Detects whether a `read_file` header (`File: <path> (lines 1-N of TOTAL)`) indicates more lines
/// exist beyond `max_lines`.
pub(super) fn file_header_indicates_more_lines(read_file_output: &str, max_lines: usize) -> bool {
    let Some(first_line) = read_file_output.lines().next() else {
        return false;
    };
    let Some(of_idx) = first_line.rfind(" of ") else {
        return false;
    };
    let rest = &first_line[of_idx + 4..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse::<usize>()
        .map(|total| total > max_lines)
        .unwrap_or(false)
}

/// Awaits `fut` while forwarding any live [`SubagentProgressUpdate`] events to `on_event`.
pub(super) async fn await_with_subagent_progress<Fut, T, F>(
    fut: Fut,
    progress_rx: &mut tokio::sync::mpsc::UnboundedReceiver<SubagentProgressUpdate>,
    on_event: &mut F,
) -> T
where
    Fut: Future<Output = T>,
    F: FnMut(AgentLoopEvent),
{
    tokio::pin!(fut);
    loop {
        tokio::select! {
            biased;
            Some(update) = progress_rx.recv() => {
                on_event(AgentLoopEvent::SubagentProgress(update));
            }
            res = &mut fut => {
                while let Ok(update) = progress_rx.try_recv() {
                    on_event(AgentLoopEvent::SubagentProgress(update));
                }
                return res;
            }
        }
    }
}

/// Executes the `delegate_subtasks` tool by reading any optional `target_files` and fanning out
/// subtasks across connected mesh workers via `SubagentDelegationPort`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_delegate_subtasks(
    port: Arc<dyn SubagentDelegationPort>,
    exec_port: Arc<dyn WorkspaceExecPort>,
    workspace: RegisteredWorkspace,
    worktree_path: String,
    clean_args: Value,
    parent_context_length: Option<u32>,
    session_read_only: bool,
    prefer_remote_workers: bool,
    call_id: String,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<SubagentProgressUpdate>>,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let Some(items) = clean_args.get("subtasks").and_then(Value::as_array) else {
        return ToolExecutionOutput::err(
            "delegate_subtasks",
            "delegate_subtasks requires a non-empty 'subtasks' array",
            started.elapsed().as_millis() as u64,
        );
    };
    if items.is_empty() {
        return ToolExecutionOutput::err(
            "delegate_subtasks",
            "subtasks array cannot be empty",
            started.elapsed().as_millis() as u64,
        );
    }

    let batch_allow_writes = clean_args.get("allow_writes").and_then(Value::as_bool);
    let batch_single_shot = clean_args.get("single_shot").and_then(Value::as_bool);
    let mut claimed_write_files: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    let skipped_count = items.len().saturating_sub(MAX_DELEGATED_SUBTASKS);
    let mut specs = Vec::with_capacity(items.len().min(MAX_DELEGATED_SUBTASKS));
    for (idx, item) in items.iter().take(MAX_DELEGATED_SUBTASKS).enumerate() {
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("Subtask {}", idx + 1));
        let raw_prompt = item
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_prompt.is_empty() {
            continue;
        }
        let role = match item
            .get("role")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("coder") => AgentRole::Coder,
            _ => AgentRole::Researcher,
        };
        let explicit_item_writes = item.get("allow_writes").and_then(Value::as_bool);
        if explicit_item_writes == Some(true) && role != AgentRole::Coder {
            return ToolExecutionOutput::err(
                "delegate_subtasks",
                format!(
                    "subtask '{title}' requested allow_writes=true with role={role:?}; scoped writes are only permitted for role='coder'"
                ),
                started.elapsed().as_millis() as u64,
            );
        }
        let explicit_writes = explicit_item_writes.or(batch_allow_writes);
        if explicit_writes == Some(true) && role == AgentRole::Coder && session_read_only {
            return ToolExecutionOutput::err(
                "delegate_subtasks",
                "write-enabled subagents are not permitted in a read-only session",
                started.elapsed().as_millis() as u64,
            );
        }

        let mut attached_files: Vec<SubagentAttachedFile> = Vec::new();
        let mut owned_target_files: Vec<String> = Vec::new();
        let mut allow_writes = false;
        if let Some(files) = item.get("target_files").and_then(Value::as_array) {
            let file_specs: Vec<(String, Option<(usize, usize)>)> = files
                .iter()
                .filter_map(|v| v.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .take(SUBAGENT_MAX_TARGET_FILES)
                .map(parse_target_file_spec)
                .collect();
            let paths: Vec<String> = file_specs.iter().map(|(p, _)| p.clone()).collect();
            if role == AgentRole::Coder && explicit_writes == Some(true) {
                allow_writes = true;
                for p in &paths {
                    let Some(norm) = normalize_rel_path(p) else {
                        return ToolExecutionOutput::err(
                            "delegate_subtasks",
                            format!(
                                "subtask '{title}' has invalid write target_file '{p}' (must be a relative path inside the workspace)"
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    };
                    if let Some(other_title) = claimed_write_files.get(&norm) {
                        return ToolExecutionOutput::err(
                            "delegate_subtasks",
                            format!(
                                "overlapping write target_file '{norm}' claimed by both '{other_title}' and '{title}'; write-enabled coder subtasks must own disjoint target_files"
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    }
                    claimed_write_files.insert(norm.clone(), title.clone());
                    owned_target_files.push(norm);
                }
            } else if role == AgentRole::Coder
                && explicit_writes.is_none()
                && !session_read_only
                && !paths.is_empty()
            {
                // Auto-enable scoped writes for Coder subtasks that declare valid, disjoint
                // target_files in a writable session (unless the caller opted out with allow_writes=false).
                let normalized: Option<Vec<String>> =
                    paths.iter().map(|p| normalize_rel_path(p)).collect();
                if let Some(norms) = normalized {
                    let mut seen_local = HashSet::new();
                    let all_disjoint = norms.iter().all(|n| {
                        !claimed_write_files.contains_key(n) && seen_local.insert(n.clone())
                    });
                    if all_disjoint {
                        allow_writes = true;
                        for norm in norms {
                            claimed_write_files.insert(norm.clone(), title.clone());
                            owned_target_files.push(norm);
                        }
                    }
                }
            }
            if !file_specs.is_empty() {
                for (p, line_range) in &file_specs {
                    let (start_line, end_line) =
                        line_range.unwrap_or((1, SUBAGENT_TARGET_FILE_MAX_LINES));
                    match exec_port
                        .execute_tool(
                            workspace.clone(),
                            worktree_path.clone(),
                            "read_file".into(),
                            json!({ "path": p, "start_line": start_line, "end_line": end_line }),
                        )
                        .await
                    {
                        Ok(out) if out.success => {
                            let truncated_by_tool = out.output.contains("...[truncated]...")
                                || (line_range.is_none()
                                    && file_header_indicates_more_lines(
                                        &out.output,
                                        SUBAGENT_TARGET_FILE_MAX_LINES,
                                    ));
                            attached_files.push(SubagentAttachedFile {
                                path: p.clone(),
                                content: Some(out.output),
                                truncated_by_tool,
                                status_note: None,
                            });
                        }
                        Ok(out) => {
                            let reason = out.output.lines().next().unwrap_or("unreadable").trim();
                            let note = if allow_writes {
                                "new file — does not exist yet; create it with `write_file`"
                                    .to_string()
                            } else {
                                format!("unavailable: {reason}")
                            };
                            attached_files.push(SubagentAttachedFile {
                                path: p.clone(),
                                content: None,
                                truncated_by_tool: false,
                                status_note: Some(note),
                            });
                        }
                        Err(err) => {
                            attached_files.push(SubagentAttachedFile {
                                path: p.clone(),
                                content: None,
                                truncated_by_tool: false,
                                status_note: Some(format!("unavailable: {err}")),
                            });
                        }
                    }
                }
            }
        }
        let single_shot = item
            .get("single_shot")
            .and_then(Value::as_bool)
            .or(batch_single_shot);
        let task_user_prompt = format!("Subtask: {title}\n\n{raw_prompt}");
        let full_prompt = render_subagent_user_prompt(
            &task_user_prompt,
            &attached_files,
            parent_context_length.filter(|&c| c >= 24_000),
        );
        if (allow_writes || (role == AgentRole::Coder && explicit_writes == Some(true)))
            && owned_target_files.is_empty()
        {
            return ToolExecutionOutput::err(
                "delegate_subtasks",
                format!(
                    "write-enabled coder subtask '{title}' must declare at least one target_file"
                ),
                started.elapsed().as_millis() as u64,
            );
        }

        // Keep `sys_prompt` invariant across sibling subtasks (putting `Subtask: {title}` in the
        // user prompt instead) so remote workers reuse the entire system + tool KV-cache prefix
        // across chunks in a batch.
        let sys_prompt = match (role, allow_writes) {
            (AgentRole::Coder, true) => format!(
                "You are a Symphony Coder subagent working inside workspace `{}`. You have read-only workspace tools (`read_file`, `grep_search`, `list_dir`, `find_files`) plus scoped write tools (`edit_file`, `write_file`) strictly confined to your owned target files: [{}]. Do not attempt to modify any other files. Apply your changes cleanly and return a concise summary of what you edited.",
                workspace.name,
                owned_target_files.join(", ")
            ),
            (AgentRole::Coder, false) => format!(
                "You are a Symphony Coder subagent working inside workspace `{}`. You have read-only workspace tools (`read_file`, `grep_search`, `list_dir`, `find_files`) — if an attached file is truncated or another referenced file is missing, use those tools to inspect the remaining lines or files before answering. Ground every defect or code claim in the exact verbatim source line(s) you observed; never speculate about unread lines, and say explicitly if no verified issues were found. Provide concise, accurate code or technical analysis for your assigned subtask.",
                workspace.name
            ),
            _ => format!(
                "You are a Symphony Researcher subagent working inside workspace `{}`. You have read-only workspace tools (`read_file`, `grep_search`, `list_dir`, `find_files`) — if an attached file is truncated or another referenced file is missing, use those tools to inspect the remaining lines or files before answering. For every bug, defect, or code finding you report, quote the exact verbatim source line(s) from the file you inspected. Never claim a defect in unread or truncated lines — read them first or state which lines were not inspected. If no genuine defects are found, briefly state the specific checks you verified rather than inventing speculative issues. Return a concise, high-signal technical brief.",
                workspace.name
            ),
        };

        specs.push(SubagentTaskSpec {
            title,
            role,
            system_prompt: sys_prompt,
            user_prompt: full_prompt,
            workspace: Some(workspace.clone()),
            worktree_path: Some(worktree_path.clone()),
            allow_writes,
            owned_target_files,
            prefer_remote_workers,
            base_user_prompt: (!attached_files.is_empty()).then_some(task_user_prompt),
            attached_files,
            local_context_length: parent_context_length,
            single_shot,
        });
    }

    if specs.is_empty() {
        return ToolExecutionOutput::err(
            "delegate_subtasks",
            "no valid subtasks with non-empty prompts were provided",
            started.elapsed().as_millis() as u64,
        );
    }

    match port
        .delegate_subtasks_with_progress(specs, call_id, progress_tx)
        .await
    {
        Ok(results) => {
            // Align combined subagent output budget with `cap_tool_output_for_context` and
            // `MAX_TOOL_OUTPUT_CHARS` (minus per-subagent header/routing/truncation-footer and
            // background job notice wrapper overhead) so trailing subagents are never amputated.
            let parent_ceiling = tool_output_context_char_limit(parent_context_length)
                .unwrap_or(24_000)
                .min(symphony_exec::MAX_TOOL_OUTPUT_CHARS);
            let header_reserve = results.len().saturating_mul(260).saturating_add(240);
            let total_char_budget = parent_ceiling.saturating_sub(header_reserve).max(1_200);
            let per_subagent_char_budget =
                (total_char_budget / results.len().max(1)).clamp(150, 24_000);

            let mut rendered = String::new();
            if skipped_count > 0 {
                rendered.push_str(&format!(
                    "[Note: {} subtasks were requested; executed the first {} and skipped {}. Split larger batches across multiple calls if needed.]\n\n",
                    items.len(),
                    MAX_DELEGATED_SUBTASKS,
                    skipped_count
                ));
            }
            let mut all_modified_files: Vec<String> = Vec::new();
            for (i, r) in results.iter().enumerate() {
                if i > 0 {
                    rendered.push_str("\n\n");
                }
                for f in &r.modified_files {
                    if !all_modified_files.contains(f) {
                        all_modified_files.push(f.clone());
                    }
                }
                let no_tools = symphony_inference::strip_xml_tool_calls(&r.content);
                let cleaned = strip_think_blocks(&no_tools);
                let trimmed = cleaned.trim();
                let body = if trimmed.chars().count() > per_subagent_char_budget {
                    let clipped: String = trimmed.chars().take(per_subagent_char_budget).collect();
                    format!("{clipped}\n...[truncated to fit parent context]")
                } else {
                    trimmed.to_string()
                };
                let routing_line = if r.routing_notes.is_empty() {
                    String::new()
                } else {
                    format!("[Routing: {}]\n", r.routing_notes.join("; "))
                };
                let attached_line = if r.attachment_summary.is_empty() {
                    String::new()
                } else {
                    format!("[Attached: {}]\n", r.attachment_summary.join(", "))
                };
                let trace_line = if !r.turn_history.is_empty()
                    && (!r.routing_notes.is_empty()
                        || r.turn_history.len() > 1
                        || !r.attachment_summary.is_empty()
                        || r.yielded_partial_output.is_some()
                        || r.prompt_tokens.is_some()
                        || r.prefill_ms.is_some()
                        || r.truncated)
                {
                    format!("[Execution Trace: {}]\n", r.turn_history.join(" | "))
                } else {
                    String::new()
                };
                let truncated_line = if r.truncated {
                    "[Warning: Subagent hit its output or context token cap — consider splitting into smaller chunks or narrowing the prompt.]\n"
                } else {
                    ""
                };
                let partial_line = if let Some(ref partial) = r.yielded_partial_output {
                    let cap = 800usize;
                    let trimmed_partial = partial.trim();
                    let shown = if trimmed_partial.chars().count() > cap {
                        let clipped: String = trimmed_partial.chars().take(cap).collect();
                        format!("{}…", clipped.trim_end())
                    } else {
                        trimmed_partial.to_string()
                    };
                    format!("[Yielded Worker Partial Output]\n{shown}\n[/Yielded Worker Partial Output]\n")
                } else {
                    String::new()
                };
                rendered.push_str(&format!(
                    "### Subagent {}: {} ({:?} on {} · {}, {:.1} tok/s)\n{}{}{}{}{}{}",
                    i + 1,
                    r.title,
                    r.role,
                    r.responder_display_name,
                    r.model_id,
                    r.tok_per_sec,
                    routing_line,
                    attached_line,
                    trace_line,
                    truncated_line,
                    partial_line,
                    body
                ));
            }
            ToolExecutionOutput::ok_with_files(
                "delegate_subtasks",
                rendered,
                started.elapsed().as_millis() as u64,
                all_modified_files,
            )
        }
        Err(e) => ToolExecutionOutput::err(
            "delegate_subtasks",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}
