use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use grep_regex::RegexMatcherBuilder;
use grep_searcher::{SearcherBuilder, Sink, SinkContext, SinkMatch};
use serde_json::{json, Value};
use symphony_core::domain::{NodeCapability, SubagentStatus};
use symphony_core::permissions::{
    FileAction, MemoryAction, OrchestrationAction, PermissionApprovalInput,
    PermissionApprovalStatus, PermissionDecision, PermissionPolicy, PermissionRule,
    PermissionScopeLevel, PolicyEvaluation, PolicyPreset, ToolInvocation, WebAction,
};
use symphony_core::{
    memory_path_matches_prefix, normalize_memory_path, normalize_memory_prefix, SymphonyStore,
};
use symphony_exec::{
    execute_custom_js_tool, JsToolCapabilities, JsToolRunRequest, ToolExecutionOutput,
};
use symphony_inference::ToolCallRequest;
use symphony_skills::{McpClientManager, SkillCatalog, ToolCategory, ToolPermission, ToolRegistry};
use uuid::Uuid;

use crate::engine::WorkspaceExecPort;

use super::{
    AgentLoopConfig, AgentLoopEvent, ApprovalWaiterPort, MeshDeviceStatus, MeshStatusPort,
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
    tool_registry: &ToolRegistry,
    skill_catalog: &SkillCatalog,
    mcp_manager: Option<&McpClientManager>,
    mesh_status_port: Option<&Arc<dyn MeshStatusPort>>,
    approval_waiter: Option<&Arc<dyn ApprovalWaiterPort>>,
    loaded_skills: &mut Vec<String>,
    approval_paused: &mut bool,
    approval_resolved: &mut bool,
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
                "tool '{}' is not permitted in this mode (read_only={})",
                call.name, config.read_only
            ),
            0,
        );
    }

    let sig_key = approval_call_signature(&canon_name, &canon_args);
    if !approved_once_calls.contains(&call.id) && !approved_once_calls.contains(&sig_key) {
        let eval = evaluate_tool_call(policy, config.read_only, &canon_name, &canon_args);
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
                        subagent_id: config
                            .subagent_options
                            .identity
                            .as_ref()
                            .map(|(id, _)| id.clone()),
                        subagent_role: config
                            .subagent_options
                            .identity
                            .as_ref()
                            .map(|(_, role)| role.clone()),
                    },
                ) {
                    Ok(approval) => {
                        let approval_id = approval.id;
                        if let Some(waiter) = approval_waiter {
                            let waiter_fut = waiter.register_waiter(approval_id);
                            if let Some((sa_id, _)) = config.subagent_options.identity.as_ref() {
                                on_event(AgentLoopEvent::SubagentProgress {
                                    subagent_id: sa_id.clone(),
                                    status: SubagentStatus::PausedApproval,
                                    turns_used: 0,
                                    active_tool: Some(canon_name.clone()),
                                    active_args_summary: Some(summary.clone()),
                                    duration_ms: started.elapsed().as_millis() as u64,
                                });
                            }
                            on_event(AgentLoopEvent::ApprovalRequired { approval });
                            let resolution = if let Some(timeout_secs) =
                                config.approval_timeout_secs
                            {
                                match tokio::time::timeout(
                                    std::time::Duration::from_secs(timeout_secs),
                                    waiter_fut,
                                )
                                .await
                                {
                                    Ok(res) => res,
                                    Err(_) => {
                                        let _ = store.resolve_permission_approval(
                                            approval_id,
                                            PermissionApprovalStatus::Denied,
                                        );
                                        return ToolExecutionOutput::err(
                                            &call.name,
                                            format!(
                                                "Permission approval timed out after {timeout_secs}s for `{summary}`. Choose an alternative approach that does not require interactive approval."
                                            ),
                                            started.elapsed().as_millis() as u64,
                                        );
                                    }
                                }
                            } else {
                                waiter_fut.await
                            };
                            match resolution {
                                Some(
                                    PermissionApprovalStatus::ApprovedOnce
                                    | PermissionApprovalStatus::ApprovedSession
                                    | PermissionApprovalStatus::ApprovedWorkspace,
                                ) => {
                                    if let Some((sa_id, _)) =
                                        config.subagent_options.identity.as_ref()
                                    {
                                        on_event(AgentLoopEvent::SubagentProgress {
                                            subagent_id: sa_id.clone(),
                                            status: SubagentStatus::Running,
                                            turns_used: 0,
                                            active_tool: Some(canon_name.clone()),
                                            active_args_summary: Some(summary.clone()),
                                            duration_ms: started.elapsed().as_millis() as u64,
                                        });
                                    }
                                    *approval_resolved = true;
                                    // Fall through to execute the approved tool call transparently.
                                }
                                Some(PermissionApprovalStatus::Denied) => {
                                    return ToolExecutionOutput::err(
                                        &call.name,
                                        format!("Permission denied by user for `{summary}`."),
                                        started.elapsed().as_millis() as u64,
                                    );
                                }
                                Some(PermissionApprovalStatus::Pending) | None => {
                                    *approval_paused = true;
                                    return ToolExecutionOutput::ok(
                                        &call.name,
                                        format!(
                                            "Action `{summary}` requires user approval (approval_id={approval_id}). Pausing turn until approved or denied."
                                        ),
                                        started.elapsed().as_millis() as u64,
                                    );
                                }
                            }
                        } else {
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
        "memories" => execute_memories_tool(store, config.workspace.id, &canon_args, started),
        "memory" => execute_memory_tool(store, config.workspace.id, &canon_args, started),
        "symphony_status" => {
            execute_symphony_status(store, config, mesh_status_port, &call.arguments).await
        }
        "manage_goal" => ToolExecutionOutput::err(
            "manage_goal",
            "manage_goal has been removed",
            started.elapsed().as_millis() as u64,
        ),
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
            if let Some(def) = tool_registry.get(&canon_name) {
                if def.category == ToolCategory::Custom {
                    let Some(source_path) = def.custom_tool_path.as_deref() else {
                        return ToolExecutionOutput::err(
                            &call.name,
                            "custom tool is missing its source path",
                            0,
                        );
                    };
                    let source = match std::fs::read_to_string(source_path) {
                        Ok(s) => s,
                        Err(e) => {
                            return ToolExecutionOutput::err(
                                &call.name,
                                format!("failed reading custom tool '{source_path}': {e}"),
                                started.elapsed().as_millis() as u64,
                            );
                        }
                    };
                    let caps = JsToolCapabilities {
                        allow_read: def.permissions.contains(&ToolPermission::Read),
                        allow_write: !config.read_only
                            && def.permissions.contains(&ToolPermission::Write),
                        allow_network: config.allow_web_tools
                            && def.permissions.contains(&ToolPermission::Network),
                    };
                    let workspace_root = if !config.worktree_path.trim().is_empty() {
                        Some(std::path::PathBuf::from(&config.worktree_path))
                    } else if !config.workspace.root_path.trim().is_empty() {
                        Some(std::path::PathBuf::from(&config.workspace.root_path))
                    } else {
                        None
                    };
                    let args_val = if canon_args.is_null() {
                        json!({})
                    } else {
                        canon_args
                    };
                    let js_res = execute_custom_js_tool(JsToolRunRequest::new(
                        canon_name.clone(),
                        source,
                        args_val,
                        workspace_root,
                        caps,
                    ))
                    .await;
                    return if js_res.success {
                        let mut out = js_res.output_text;
                        if !js_res.logs.is_empty() {
                            out = format!("{out}\n\n[ctx.log]\n{}", js_res.logs.join("\n"));
                        }
                        ToolExecutionOutput::ok(&call.name, out, js_res.duration_ms)
                    } else {
                        ToolExecutionOutput::err(
                            &call.name,
                            js_res
                                .error
                                .unwrap_or_else(|| "custom JS tool execution failed".into()),
                            js_res.duration_ms,
                        )
                    };
                }
            }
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

    let mut session_rules = Vec::new();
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

    let trust_profile = config.trust_profile_override.unwrap_or_else(|| {
        store
            .get_trust_profile(Some(config.workspace.id))
            .map(|s| s.effective_profile)
            .unwrap_or_default()
    });

    let mut policy = PermissionPolicy::from_preset(preset)
        .with_trust_profile(trust_profile)
        .with_rules(global_rules, workspace_rules, session_rules);
    if config.approval_timeout_secs == Some(0) {
        policy.interactive = false;
    }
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
        "file" => {
            let action = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let path = canon_args.get("path").and_then(Value::as_str).unwrap_or("");
            if matches!(action, "move" | "copy") {
                let dst = canon_args
                    .get("dest_path")
                    .and_then(Value::as_str)
                    .unwrap_or("?");
                format!("file {action}: {path} -> {dst}")
            } else if action == "snapshot" {
                let name = canon_args
                    .get("name")
                    .or_else(|| canon_args.get("snapshot"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("latest");
                format!("file snapshot: {name}")
            } else if action == "diff" && path.trim().is_empty() {
                "file diff: workspace".to_string()
            } else {
                let target = if path.is_empty() { "?" } else { path };
                format!("file {action}: {target}")
            }
        }
        "run_command" => {
            let cmd = canon_args
                .get("argv")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            let cwd = canon_args
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != ".");
            let display = if cmd.trim().is_empty() {
                "?"
            } else {
                cmd.trim()
            };
            match cwd {
                Some(dir) => format!("run ({dir}): {display}"),
                None => format!("run: {display}"),
            }
        }
        "web" => {
            let action = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("search");
            if action == "fetch" {
                let url = canon_args.get("url").and_then(Value::as_str).unwrap_or("");
                format!("web fetch: {url}")
            } else {
                let q = canon_args
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let source = canon_args
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("web");
                match source {
                    "stackoverflow" => format!("stackoverflow search: {q}"),
                    "github" | "github_issues" => format!("github issues: {q}"),
                    "github_repos" => format!("github repos: {q}"),
                    "mdn" => format!("mdn search: {q}"),
                    "packages" | "crates" | "crates_io" | "cargo" | "npm" | "pypi" => {
                        let eco = canon_args
                            .get("ecosystem")
                            .and_then(Value::as_str)
                            .unwrap_or(match source {
                                "npm" => "npm",
                                "pypi" => "pypi",
                                _ => "cargo",
                            });
                        format!("{eco} packages: {q}")
                    }
                    _ => format!("web search: {q}"),
                }
            }
        }
        "memories" => {
            let action = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list");
            match action {
                "find" => {
                    let pat = canon_args
                        .get("pattern")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    format!("memories find: {pat}")
                }
                "grep" | "search" => {
                    let q = canon_args
                        .get("query")
                        .or_else(|| canon_args.get("pattern"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    format!("memories {action}: {q}")
                }
                _ => {
                    if let Some(path) = canon_args
                        .get("path")
                        .or_else(|| canon_args.get("prefix"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        format!("memories list: {path}")
                    } else {
                        "memories list".to_string()
                    }
                }
            }
        }
        "memory" => {
            let action = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let path = canon_args
                .get("path")
                .or_else(|| canon_args.get("key"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("?");
            if matches!(action, "move" | "copy") {
                let dest = canon_args
                    .get("dest_path")
                    .or_else(|| canon_args.get("to"))
                    .or_else(|| canon_args.get("destination"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("?");
                format!("memory {action}: {path} -> {dest}")
            } else {
                format!("memory {action}: {path}")
            }
        }
        other => other.to_string(),
    }
}

/// Evaluates a canonical tool call against the active [`PermissionPolicy`] and session mode.
pub(super) fn evaluate_tool_call(
    policy: &PermissionPolicy,
    read_only: bool,
    canon_name: &str,
    canon_args: &Value,
) -> PolicyEvaluation {
    match canon_name {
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
                "diff" => {
                    let target_path = if path.trim().is_empty() {
                        ".".to_string()
                    } else {
                        path
                    };
                    return policy.evaluate(&ToolInvocation::File {
                        action: FileAction::Read,
                        path: target_path,
                    });
                }
                "write" => FileAction::Write,
                "edit" | "revert" => FileAction::Edit,
                "delete" => FileAction::Delete,
                "snapshot" => {
                    if read_only {
                        return PolicyEvaluation {
                            decision: PermissionDecision::Deny,
                            matched_rule_id: None,
                            reason: "file snapshot is not permitted in read-only mode".into(),
                            suggested_rule: None,
                        };
                    }
                    return policy.evaluate(&ToolInvocation::File {
                        action: FileAction::Read,
                        path: ".".to_string(),
                    });
                }
                "copy" => {
                    if read_only {
                        return PolicyEvaluation {
                            decision: PermissionDecision::Deny,
                            matched_rule_id: None,
                            reason: "file copy is not permitted in read-only mode".into(),
                            suggested_rule: None,
                        };
                    }
                    let dest = canon_args
                        .get("dest_path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let read_eval = policy.evaluate(&ToolInvocation::File {
                        action: FileAction::Read,
                        path,
                    });
                    let write_eval = policy.evaluate(&ToolInvocation::File {
                        action: FileAction::Write,
                        path: dest,
                    });
                    return if write_eval.decision > read_eval.decision {
                        write_eval
                    } else {
                        read_eval
                    };
                }
                "move" => {
                    if read_only {
                        return PolicyEvaluation {
                            decision: PermissionDecision::Deny,
                            matched_rule_id: None,
                            reason: "file move is not permitted in read-only mode".into(),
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
            if !action.is_read_only() && read_only {
                return PolicyEvaluation {
                    decision: PermissionDecision::Deny,
                    matched_rule_id: None,
                    reason: format!(
                        "file {} is not permitted in read-only mode",
                        action.as_str()
                    ),
                    suggested_rule: None,
                };
            }
            policy.evaluate(&ToolInvocation::File { action, path })
        }
        "files" => {
            let action = match canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
            {
                "list" => FileAction::List,
                "find" | "grep" => FileAction::Search,
                other => {
                    return PolicyEvaluation {
                        decision: PermissionDecision::Deny,
                        matched_rule_id: None,
                        reason: format!(
                            "unsupported files action '{other}'; use list, find, or grep"
                        ),
                        suggested_rule: None,
                    };
                }
            };
            let path = canon_args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_string();
            policy.evaluate(&ToolInvocation::File { action, path })
        }
        "run_command" => {
            if read_only {
                return PolicyEvaluation {
                    decision: PermissionDecision::Deny,
                    matched_rule_id: None,
                    reason: "command execution is not permitted in read-only mode".into(),
                    suggested_rule: None,
                };
            }
            let Some(arr) = canon_args.get("argv").and_then(Value::as_array) else {
                return PolicyEvaluation {
                    decision: PermissionDecision::Deny,
                    matched_rule_id: None,
                    reason: "missing required string array parameter 'argv'".into(),
                    suggested_rule: None,
                };
            };
            let mut argv = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return PolicyEvaluation {
                        decision: PermissionDecision::Deny,
                        matched_rule_id: None,
                        reason: "every entry in 'argv' must be a string".into(),
                        suggested_rule: None,
                    };
                };
                argv.push(s.to_string());
            }
            if let Some(cwd) = canon_args
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != ".")
            {
                if let Some(reason) = symphony_core::permissions::hard_denied_path(cwd, true) {
                    return PolicyEvaluation {
                        decision: PermissionDecision::Deny,
                        matched_rule_id: None,
                        reason,
                        suggested_rule: None,
                    };
                }
            }
            policy.evaluate(&ToolInvocation::Command { argv })
        }
        "web" => {
            let action_str = canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("search");
            match action_str {
                "search" => {
                    let source = canon_args
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or("web");
                    let domain = match source {
                        "stackoverflow" => Some("api.stackexchange.com".to_string()),
                        "github" | "github_issues" | "github_repos" => {
                            Some("api.github.com".to_string())
                        }
                        "mdn" => Some("developer.mozilla.org".to_string()),
                        "packages" | "crates" | "crates_io" | "cargo" | "npm" | "pypi" => {
                            let eco = canon_args
                                .get("ecosystem")
                                .and_then(Value::as_str)
                                .unwrap_or(match source {
                                    "npm" => "npm",
                                    "pypi" => "pypi",
                                    _ => "cargo",
                                });
                            Some(
                                match eco {
                                    "npm" => "registry.npmjs.org",
                                    "pypi" => "pypi.org",
                                    _ => "crates.io",
                                }
                                .to_string(),
                            )
                        }
                        _ => None,
                    };
                    policy.evaluate(&ToolInvocation::Web {
                        action: WebAction::Search,
                        domain,
                    })
                }
                "fetch" => {
                    let domain = canon_args
                        .get("url")
                        .and_then(Value::as_str)
                        .and_then(extract_url_host);
                    policy.evaluate(&ToolInvocation::Web {
                        action: WebAction::Fetch,
                        domain,
                    })
                }
                other => PolicyEvaluation {
                    decision: PermissionDecision::Deny,
                    matched_rule_id: None,
                    reason: format!("unsupported web action '{other}'; use search or fetch"),
                    suggested_rule: None,
                },
            }
        }
        "memories" => policy.evaluate(&ToolInvocation::Memory {
            action: MemoryAction::Recall,
            scope: Some("workspace".to_string()),
        }),
        "memory" => {
            let action = match canon_args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("read")
            {
                "write" | "save" | "edit" | "move" | "copy" => MemoryAction::Save,
                "delete" => MemoryAction::Delete,
                _ => MemoryAction::Recall,
            };
            policy.evaluate(&ToolInvocation::Memory {
                action,
                scope: Some("workspace".to_string()),
            })
        }
        "symphony_status" => policy.evaluate(&ToolInvocation::Orchestration {
            action: OrchestrationAction::Status,
        }),
        "subagent" => policy.evaluate(&ToolInvocation::Orchestration {
            action: OrchestrationAction::Subagent,
        }),
        "compact" => symphony_core::permissions::PolicyEvaluation {
            decision: PermissionDecision::Allow,
            matched_rule_id: None,
            reason: "built-in context compaction tool".into(),
            suggested_rule: None,
        },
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
    mesh_status_port: Option<&Arc<dyn MeshStatusPort>>,
    args: &Value,
) -> ToolExecutionOutput {
    let scope = args
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut out = match scope {
        "mesh" => {
            let Some(port) = mesh_status_port else {
                return ToolExecutionOutput::err(
                    "symphony_status",
                    "mesh status inspection is not enabled in this session",
                    0,
                );
            };
            execute_get_mesh_status(Arc::clone(port), args).await
        }
        "workspace" => {
            execute_get_workspace_context(store, config, mesh_status_port.map(Arc::as_ref), args)
        }
        other => ToolExecutionOutput::err(
            "symphony_status",
            format!("unsupported symphony_status scope '{other}'; use mesh or workspace"),
            0,
        ),
    };
    out.tool_name = "symphony_status".to_string();
    out
}

fn extract_memory_tags(arguments: &Value) -> Option<Vec<String>> {
    arguments.get("tags").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(ToString::to_string)
            .collect()
    })
}

fn format_memory_tags(tags: &[String]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", tags.join(", "))
    }
}

fn extract_memory_snippet(content: &str, query_lower: Option<&str>) -> String {
    let chosen = query_lower
        .and_then(|ql| {
            content
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && line.to_ascii_lowercase().contains(ql))
        })
        .or_else(|| content.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or("");
    const MAX_SNIPPET_CHARS: usize = 160;
    let mut chars = chosen.chars();
    let prefix: String = chars.by_ref().take(MAX_SNIPPET_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

struct MemoryGrepSink<'a> {
    path: &'a str,
    results: &'a mut Vec<String>,
    match_count: &'a mut usize,
    max_matches: usize,
    line_cap: usize,
}

impl Sink for MemoryGrepSink<'_> {
    type Error = std::io::Error;

    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        mat: &SinkMatch<'_>,
    ) -> std::result::Result<bool, Self::Error> {
        let base_line = mat.line_number().unwrap_or(1);
        let raw = mat
            .bytes()
            .strip_suffix(b"\n")
            .unwrap_or(mat.bytes())
            .strip_suffix(b"\r")
            .unwrap_or_else(|| mat.bytes().strip_suffix(b"\n").unwrap_or(mat.bytes()));
        let text = String::from_utf8_lossy(raw);
        for (offset, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let formatted = format!("{}:{}:{}", self.path, base_line + offset as u64, line);
            self.results.push(truncate_grep_line(&formatted, 320));
            if self.results.len() >= self.line_cap {
                break;
            }
        }
        *self.match_count += 1;
        Ok(*self.match_count < self.max_matches && self.results.len() < self.line_cap)
    }

    fn context(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        ctx: &SinkContext<'_>,
    ) -> std::result::Result<bool, Self::Error> {
        if self.results.len() >= self.line_cap {
            return Ok(false);
        }
        let line_num = ctx.line_number().unwrap_or(1);
        let raw = ctx
            .bytes()
            .strip_suffix(b"\n")
            .unwrap_or(ctx.bytes())
            .strip_suffix(b"\r")
            .unwrap_or_else(|| ctx.bytes().strip_suffix(b"\n").unwrap_or(ctx.bytes()));
        let text = String::from_utf8_lossy(raw);
        let formatted = format!("{}-{}-{}", self.path, line_num, text);
        self.results.push(truncate_grep_line(&formatted, 320));
        Ok(self.results.len() < self.line_cap)
    }

    fn context_break(
        &mut self,
        _searcher: &grep_searcher::Searcher,
    ) -> std::result::Result<bool, Self::Error> {
        if self.results.len() < self.line_cap {
            self.results.push("--".to_string());
        }
        Ok(self.results.len() < self.line_cap)
    }
}

fn truncate_grep_line(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub(super) fn memory_folder_sort_rank(key: &str) -> (u8, &str) {
    match key.split_once('/').map(|(dir, _)| dir) {
        Some("plans") => (0, key),
        Some("designs") => (1, key),
        Some("reports") => (2, key),
        Some("context") => (3, key),
        Some(_) => (4, key),
        None => (5, key),
    }
}

pub(super) fn execute_memories_tool(
    store: &SymphonyStore,
    workspace_id: Uuid,
    arguments: &Value,
    started: Instant,
) -> ToolExecutionOutput {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let tag = arguments
        .get("tag")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let path_prefix = match arguments
        .get("path")
        .or_else(|| arguments.get("prefix"))
        .or_else(|| arguments.get("folder"))
        .and_then(Value::as_str)
    {
        Some(raw) => match normalize_memory_prefix(raw) {
            Ok(p) => p,
            Err(err) => return ToolExecutionOutput::err("memories", err, 0),
        },
        None => None,
    };
    let max_results = arguments
        .get("max_results")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, 200))
        .unwrap_or(50);

    match action {
        "list" => {
            let mut mems = match store.list_workspace_memories(workspace_id, None) {
                Ok(m) => m,
                Err(e) => {
                    return ToolExecutionOutput::err(
                        "memories",
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            if let Some(ref prefix) = path_prefix {
                mems.retain(|m| memory_path_matches_prefix(&m.key, prefix));
            }
            if let Some(t) = tag {
                mems.retain(|m| m.tags.iter().any(|mt| mt.eq_ignore_ascii_case(t)));
            }
            mems.sort_by(|a, b| {
                memory_folder_sort_rank(&a.key).cmp(&memory_folder_sort_rank(&b.key))
            });
            if mems.is_empty() {
                let msg = match (&path_prefix, tag) {
                    (Some(p), Some(t)) => {
                        format!("No workspace memories found under `{p}/` with tag `{t}`.")
                    }
                    (Some(p), None) => format!("No workspace memories found under `{p}/`."),
                    (None, Some(t)) => format!("No workspace memories found with tag `{t}`."),
                    (None, None) => "No workspace memories found.".to_string(),
                };
                return ToolExecutionOutput::ok(
                    "memories",
                    msg,
                    started.elapsed().as_millis() as u64,
                );
            }
            let total = mems.len();
            let shown = total.min(max_results);
            let mut lines = mems
                .iter()
                .take(shown)
                .map(|m| {
                    format!(
                        "- `{}`{} ({} chars)",
                        m.key,
                        format_memory_tags(&m.tags),
                        m.content.chars().count()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            if total > shown {
                lines.push_str(&format!("\n...({total} total; showing {shown})"));
            }
            ToolExecutionOutput::ok(
                "memories",
                format!("Workspace Memories:\n{lines}"),
                started.elapsed().as_millis() as u64,
            )
        }
        "find" => {
            let pattern = arguments
                .get("pattern")
                .or_else(|| arguments.get("query"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let mut mems = match store.list_workspace_memories(workspace_id, None) {
                Ok(m) => m,
                Err(e) => {
                    return ToolExecutionOutput::err(
                        "memories",
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            if let Some(ref prefix) = path_prefix {
                mems.retain(|m| memory_path_matches_prefix(&m.key, prefix));
            }
            if let Some(t) = tag {
                mems.retain(|m| m.tags.iter().any(|mt| mt.eq_ignore_ascii_case(t)));
            }
            if !pattern.is_empty() {
                let pat_lower = pattern.to_ascii_lowercase();
                mems.retain(|m| {
                    let key_lower = m.key.to_ascii_lowercase();
                    simple_glob_match(&pat_lower, &key_lower) || key_lower.contains(&pat_lower)
                });
            }
            mems.sort_by(|a, b| {
                memory_folder_sort_rank(&a.key).cmp(&memory_folder_sort_rank(&b.key))
            });
            if mems.is_empty() {
                return ToolExecutionOutput::ok(
                    "memories",
                    format!("No memory files matched pattern '{pattern}'."),
                    started.elapsed().as_millis() as u64,
                );
            }
            let total = mems.len();
            let shown = total.min(max_results);
            let mut lines = mems
                .iter()
                .take(shown)
                .map(|m| {
                    format!(
                        "- `{}`{} ({} chars)",
                        m.key,
                        format_memory_tags(&m.tags),
                        m.content.chars().count()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            if total > shown {
                lines.push_str(&format!("\n...({total} total; showing {shown})"));
            }
            ToolExecutionOutput::ok(
                "memories",
                format!("Matching Memory Files:\n{lines}"),
                started.elapsed().as_millis() as u64,
            )
        }
        "grep" | "search" => {
            let query = arguments
                .get("query")
                .or_else(|| arguments.get("pattern"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if query.is_none() && tag.is_none() && path_prefix.is_none() {
                return ToolExecutionOutput::err(
                    "memories",
                    "memories grep requires a non-empty 'query' (or 'path'/'tag'); use action='list' to list all paths",
                    0,
                );
            }
            let mut mems = match store.list_workspace_memories(workspace_id, None) {
                Ok(m) => m,
                Err(e) => {
                    return ToolExecutionOutput::err(
                        "memories",
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            if let Some(ref prefix) = path_prefix {
                mems.retain(|m| memory_path_matches_prefix(&m.key, prefix));
            }
            if let Some(t) = tag {
                mems.retain(|m| m.tags.iter().any(|mt| mt.eq_ignore_ascii_case(t)));
            }
            mems.sort_by(|a, b| {
                memory_folder_sort_rank(&a.key).cmp(&memory_folder_sort_rank(&b.key))
            });

            let Some(query) = query else {
                if mems.is_empty() {
                    return ToolExecutionOutput::ok(
                        "memories",
                        "No matching workspace memories found.",
                        started.elapsed().as_millis() as u64,
                    );
                }
                let total = mems.len();
                let shown = total.min(max_results);
                let mut lines = mems
                    .iter()
                    .take(shown)
                    .map(|m| {
                        let snippet = extract_memory_snippet(&m.content, None);
                        format!(
                            "- `{}`{} ({} chars): {}",
                            m.key,
                            format_memory_tags(&m.tags),
                            m.content.chars().count(),
                            snippet
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if total > shown {
                    lines.push_str(&format!("\n...({total} total; showing {shown})"));
                }
                return ToolExecutionOutput::ok(
                    "memories",
                    format!("Matching Workspace Memories:\n{lines}"),
                    started.elapsed().as_millis() as u64,
                );
            };

            let case_sensitive = arguments
                .get("case_sensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let context_lines = arguments
                .get("context_lines")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).min(5))
                .unwrap_or(0);
            let max_matches = arguments
                .get("max_matches")
                .or_else(|| arguments.get("max_results"))
                .and_then(Value::as_u64)
                .map(|v| (v as usize).clamp(1, 200))
                .unwrap_or(max_results);
            let line_cap = max_matches
                .saturating_mul(context_lines * 2 + 2)
                .max(max_matches);

            let matcher = RegexMatcherBuilder::new()
                .case_insensitive(!case_sensitive)
                .build(query)
                .or_else(|_| {
                    RegexMatcherBuilder::new()
                        .case_insensitive(!case_sensitive)
                        .fixed_strings(true)
                        .build(query)
                });
            let matcher = match matcher {
                Ok(m) => m,
                Err(e) => {
                    return ToolExecutionOutput::err(
                        "memories",
                        format!("invalid grep query '{query}': {e}"),
                        started.elapsed().as_millis() as u64,
                    );
                }
            };

            let mut searcher = SearcherBuilder::new()
                .line_number(true)
                .before_context(context_lines)
                .after_context(context_lines)
                .build();
            let mut results: Vec<String> = Vec::new();
            let mut match_count = 0usize;
            let query_lower = query.to_ascii_lowercase();

            for m in &mems {
                if match_count >= max_matches || results.len() >= line_cap {
                    break;
                }
                let before = match_count;
                let mut sink = MemoryGrepSink {
                    path: &m.key,
                    results: &mut results,
                    match_count: &mut match_count,
                    max_matches,
                    line_cap,
                };
                let _ = searcher.search_slice(&matcher, m.content.as_bytes(), &mut sink);
                if match_count == before {
                    let path_hit = if case_sensitive {
                        m.key.contains(query) || m.tags.iter().any(|t| t.contains(query))
                    } else {
                        m.key.to_ascii_lowercase().contains(&query_lower)
                            || m.tags
                                .iter()
                                .any(|t| t.to_ascii_lowercase().contains(&query_lower))
                    };
                    if path_hit && results.len() < line_cap {
                        let snippet = extract_memory_snippet(&m.content, Some(&query_lower));
                        results.push(truncate_grep_line(
                            &format!(
                                "{}:0:[path/tag]{}: {}",
                                m.key,
                                format_memory_tags(&m.tags),
                                snippet
                            ),
                            320,
                        ));
                        match_count += 1;
                    }
                }
            }

            if results.is_empty() {
                return ToolExecutionOutput::ok(
                    "memories",
                    "No matching workspace memories found.",
                    started.elapsed().as_millis() as u64,
                );
            }
            let mut out = results.join("\n");
            if match_count >= max_matches {
                out.push_str(&format!("\n...(capped at {max_matches} matches)"));
            }
            ToolExecutionOutput::ok("memories", out, started.elapsed().as_millis() as u64)
        }
        other => ToolExecutionOutput::err(
            "memories",
            format!("unsupported memories action '{other}'; use list, find, or grep"),
            0,
        ),
    }
}

pub(super) fn execute_memory_tool(
    store: &SymphonyStore,
    workspace_id: Uuid,
    arguments: &Value,
    started: Instant,
) -> ToolExecutionOutput {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let raw_key = arguments
        .get("path")
        .or_else(|| arguments.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    match action {
        "read" => {
            if raw_key.is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    "memory read requires a non-empty 'path'; use `memories` (`action=\"list\"`, `\"find\"`, or `\"grep\"`) to discover paths",
                    0,
                );
            }
            let key = match normalize_memory_path(raw_key) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            let start_line = arguments
                .get("start_line")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).max(1));
            let end_line = arguments
                .get("end_line")
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            match store.get_workspace_memory_by_key(workspace_id, &key) {
                Ok(Some(m)) => {
                    let body = if start_line.is_some() || end_line.is_some() {
                        let all_lines: Vec<&str> = m.content.lines().collect();
                        let total = all_lines.len();
                        let start = start_line.unwrap_or(1).max(1);
                        let end = end_line
                            .unwrap_or((start + 399).min(total.max(1)))
                            .min(total)
                            .max(start.saturating_sub(1));
                        let mut out = format!(
                            "Workspace Memory `{}`{} (lines {start}-{end} of {total}):\n",
                            m.key,
                            format_memory_tags(&m.tags)
                        );
                        if start <= total {
                            for (idx, line) in all_lines[(start - 1)..end].iter().enumerate() {
                                out.push_str(&format!("{:>5} | {}\n", start + idx, line));
                            }
                        }
                        out
                    } else {
                        format!(
                            "Workspace Memory `{}`{}:\n{}",
                            m.key,
                            format_memory_tags(&m.tags),
                            m.content
                        )
                    };
                    ToolExecutionOutput::ok("memory", body, started.elapsed().as_millis() as u64)
                }
                Ok(None) => ToolExecutionOutput::ok(
                    "memory",
                    format!("No workspace memory found at `{key}`."),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "write" => {
            let content = arguments
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let tags = extract_memory_tags(arguments).unwrap_or_default();
            if raw_key.is_empty() || content.is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    "memory write requires non-empty 'path' and 'content'",
                    0,
                );
            }
            let key = match normalize_memory_path(raw_key) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            let existing = match store.get_workspace_memory_by_key(workspace_id, &key) {
                Ok(m) => m,
                Err(e) => {
                    return ToolExecutionOutput::err(
                        "memory",
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            match store.upsert_workspace_memory(workspace_id, &key, content, tags) {
                Ok(mem) => {
                    let msg = if let Some(prev) = existing {
                        format!(
                            "Updated workspace memory `{}` ({} chars; previous {} chars).",
                            mem.key,
                            mem.content.chars().count(),
                            prev.content.chars().count()
                        )
                    } else {
                        format!(
                            "Saved workspace memory `{}` ({} chars).",
                            mem.key,
                            mem.content.chars().count()
                        )
                    };
                    ToolExecutionOutput::ok("memory", msg, started.elapsed().as_millis() as u64)
                }
                Err(e) => ToolExecutionOutput::err(
                    "memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "edit" => {
            if raw_key.is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    "memory edit requires a non-empty 'key'",
                    0,
                );
            }
            let key = match normalize_memory_path(raw_key) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            let key = key.as_str();
            let mut edits: Vec<(&str, &str)> = Vec::new();
            if let Some(arr) = arguments.get("edits").and_then(Value::as_array) {
                if arr.is_empty() {
                    return ToolExecutionOutput::err(
                        "memory",
                        "memory edit 'edits' array must not be empty",
                        0,
                    );
                }
                for (idx, item) in arr.iter().enumerate() {
                    let Some(target) = item
                        .get("target")
                        .or_else(|| item.get("search"))
                        .and_then(Value::as_str)
                    else {
                        return ToolExecutionOutput::err(
                            "memory",
                            format!("memory edit item #{idx} requires a 'target' string"),
                            0,
                        );
                    };
                    let Some(replacement) = item
                        .get("replacement")
                        .or_else(|| item.get("replace"))
                        .and_then(Value::as_str)
                    else {
                        return ToolExecutionOutput::err(
                            "memory",
                            format!("memory edit item #{idx} requires a 'replacement' string"),
                            0,
                        );
                    };
                    edits.push((target, replacement));
                }
            } else {
                let Some(target) = arguments
                    .get("target")
                    .or_else(|| arguments.get("search"))
                    .and_then(Value::as_str)
                else {
                    return ToolExecutionOutput::err(
                        "memory",
                        "memory edit requires 'target' (or 'edits' array)",
                        0,
                    );
                };
                let Some(replacement) = arguments
                    .get("replacement")
                    .or_else(|| arguments.get("replace"))
                    .and_then(Value::as_str)
                else {
                    return ToolExecutionOutput::err(
                        "memory",
                        "memory edit requires 'replacement'",
                        0,
                    );
                };
                edits.push((target, replacement));
            }
            for (idx, (target, _replacement)) in edits.iter().enumerate() {
                if target.is_empty() {
                    return ToolExecutionOutput::err(
                        "memory",
                        format!("memory edit #{idx} requires a non-empty 'target'"),
                        0,
                    );
                }
            }
            let existing = match store.get_workspace_memory_by_key(workspace_id, key) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return ToolExecutionOutput::err(
                        "memory",
                        format!(
                            "workspace memory `{key}` not found; use action='write' to create it"
                        ),
                        started.elapsed().as_millis() as u64,
                    );
                }
                Err(e) => {
                    return ToolExecutionOutput::err(
                        "memory",
                        e.to_string(),
                        started.elapsed().as_millis() as u64,
                    );
                }
            };
            let mut staged = existing.content.clone();
            for (idx, (target, replacement)) in edits.iter().enumerate() {
                let matches: Vec<(usize, &str)> = staged.match_indices(target).collect();
                match matches.len() {
                    0 => {
                        return ToolExecutionOutput::err(
                            "memory",
                            format!(
                                "memory edit #{idx} failed on `{key}`: target text not found; call memory(action='read', key='{key}') to inspect current content"
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    }
                    1 => {
                        let start = matches[0].0;
                        let end = start + target.len();
                        staged.replace_range(start..end, replacement);
                    }
                    n => {
                        return ToolExecutionOutput::err(
                            "memory",
                            format!(
                                "memory edit #{idx} failed on `{key}`: target text matched {n} times; provide more surrounding context"
                            ),
                            started.elapsed().as_millis() as u64,
                        );
                    }
                }
            }
            if staged.trim().is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    format!(
                        "memory edit would leave `{key}` empty; use action='delete' to remove it"
                    ),
                    started.elapsed().as_millis() as u64,
                );
            }
            let final_tags = extract_memory_tags(arguments).unwrap_or(existing.tags);
            match store.upsert_workspace_memory(workspace_id, key, &staged, final_tags) {
                Ok(mem) => ToolExecutionOutput::ok(
                    "memory",
                    format!(
                        "Applied {} surgical edit(s) to workspace memory `{}` (now {} chars).",
                        edits.len(),
                        mem.key,
                        mem.content.chars().count()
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
        "move" => {
            let raw_to = arguments
                .get("dest_path")
                .or_else(|| arguments.get("to"))
                .or_else(|| arguments.get("destination"))
                .or_else(|| arguments.get("new_key"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if raw_key.is_empty() || raw_to.is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    "memory move requires non-empty 'path' and 'dest_path'",
                    0,
                );
            }
            let from_key = match normalize_memory_path(raw_key) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            let to_key = match normalize_memory_path(raw_to) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            match store.move_workspace_memory(workspace_id, &from_key, &to_key) {
                Ok(Some(mem)) => ToolExecutionOutput::ok(
                    "memory",
                    format!(
                        "Moved workspace memory `{from_key}` -> `{}` ({} chars).",
                        mem.key,
                        mem.content.chars().count()
                    ),
                    started.elapsed().as_millis() as u64,
                ),
                Ok(None) => ToolExecutionOutput::err(
                    "memory",
                    format!("workspace memory `{from_key}` not found"),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "copy" => {
            let raw_to = arguments
                .get("dest_path")
                .or_else(|| arguments.get("to"))
                .or_else(|| arguments.get("destination"))
                .or_else(|| arguments.get("new_key"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if raw_key.is_empty() || raw_to.is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    "memory copy requires non-empty 'path' and 'dest_path'",
                    0,
                );
            }
            let from_key = match normalize_memory_path(raw_key) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            let to_key = match normalize_memory_path(raw_to) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            match store.copy_workspace_memory(workspace_id, &from_key, &to_key) {
                Ok(Some(mem)) => ToolExecutionOutput::ok(
                    "memory",
                    format!(
                        "Copied workspace memory `{from_key}` -> `{}` ({} chars).",
                        mem.key,
                        mem.content.chars().count()
                    ),
                    started.elapsed().as_millis() as u64,
                ),
                Ok(None) => ToolExecutionOutput::err(
                    "memory",
                    format!("workspace memory `{from_key}` not found"),
                    started.elapsed().as_millis() as u64,
                ),
                Err(e) => ToolExecutionOutput::err(
                    "memory",
                    e.to_string(),
                    started.elapsed().as_millis() as u64,
                ),
            }
        }
        "delete" => {
            if raw_key.is_empty() {
                return ToolExecutionOutput::err(
                    "memory",
                    "memory delete requires a non-empty 'path'",
                    0,
                );
            }
            let key = match normalize_memory_path(raw_key) {
                Ok(k) => k,
                Err(err) => return ToolExecutionOutput::err("memory", err, 0),
            };
            match store.delete_workspace_memory_by_key(workspace_id, &key) {
                Ok(true) => ToolExecutionOutput::ok(
                    "memory",
                    format!("Deleted workspace memory `{key}`."),
                    started.elapsed().as_millis() as u64,
                ),
                Ok(false) => ToolExecutionOutput::ok(
                    "memory",
                    format!("No workspace memory found at `{key}`."),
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
                "unsupported memory action '{other}'; use read, write, edit, delete, move, or copy"
            ),
            0,
        ),
    }
}

/// Executes the `get_mesh_status` tool, formatting connected/paired LAN devices, telemetry,
/// and slot utilization in a compact, LLM-friendly report.
pub(super) async fn execute_get_mesh_status(
    port: Arc<dyn MeshStatusPort>,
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
                            "\n  share_enabled={} | caps=[{}] | free_mem={} MB | power={} | thermal={}",
                            dev.share_enabled,
                            caps_str,
                            dev.free_mem_mb,
                            power_str,
                            thermal_str,
                        ));
                    }
                    out.push('\n');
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

/// Executes the `get_workspace_context` tool, surfacing current workspace configuration,
/// `code_exec` host locality, and other registered workspaces without exposing host paths.
pub(super) fn execute_get_workspace_context(
    store: &SymphonyStore,
    config: &AgentLoopConfig,
    mesh_status_port: Option<&dyn MeshStatusPort>,
    arguments: &Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let include_all = arguments
        .get("include_all_workspaces")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let local_ident = mesh_status_port.and_then(MeshStatusPort::local_node_identity);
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
        "Current Workspace: {} (`{}`)\nDefault Branch: `{}`\nConfigured Test Command: {}\ncode_exec Host: {}\n",
        ws.name,
        ws.id,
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
                        "- {} (`{}`) | branch=`{}` | host={}\n",
                        other.name, other.id, other.default_branch, owner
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use symphony_core::permissions::PolicyPreset;

    #[test]
    fn evaluate_tool_call_gates_file_copy_diff_snapshot_revert_and_redirects_git() {
        let plan = PermissionPolicy::from_preset(PolicyPreset::Plan);
        let agent = PermissionPolicy::from_preset(PolicyPreset::Agent);

        // diff is read-only: allowed in Plan and Agent
        assert_eq!(
            evaluate_tool_call(&plan, true, "file", &json!({"action": "diff"})).decision,
            PermissionDecision::Allow
        );

        // snapshot, revert, copy are denied in Plan, allowed in Agent
        for args in [
            json!({"action": "snapshot", "name": "s1"}),
            json!({"action": "revert", "path": "src/lib.rs"}),
            json!({"action": "copy", "path": "src/a.rs", "dest_path": "src/b.rs"}),
        ] {
            assert_eq!(
                evaluate_tool_call(&plan, true, "file", &args).decision,
                PermissionDecision::Deny,
                "plan should deny {args}"
            );
            assert_eq!(
                evaluate_tool_call(&agent, false, "file", &args).decision,
                PermissionDecision::Allow,
                "agent should allow {args}"
            );
        }

        // Hard-denied git binary in run_command redirects the agent to `file` diff/snapshot/revert
        let git_eval = evaluate_tool_call(
            &agent,
            false,
            "run_command",
            &json!({"argv": ["git", "status"]}),
        );
        assert_eq!(git_eval.decision, PermissionDecision::Deny);
        assert!(
            git_eval.reason.contains("file")
                && git_eval.reason.contains("revert")
                && git_eval.reason.contains("diff"),
            "unexpected git deny reason: {}",
            git_eval.reason
        );
    }
}
