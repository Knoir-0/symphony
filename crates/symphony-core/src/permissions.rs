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
    /// Matches direct-argv command execution (`program` exact match + optional leading `args_prefix` tokens).
    Command {
        program: String,
        #[serde(default)]
        args_prefix: Vec<String>,
    },
    /// Catch-all matcher for simple named tools (e.g. `"load_skill"`).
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
            Self::Command {
                program,
                args_prefix,
            } => {
                let norm = normalize_command_program(program);
                if args_prefix.is_empty() {
                    write!(f, "command({norm} *)")
                } else {
                    write!(f, "command({norm} {} *)", args_prefix.join(" "))
                }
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
            (
                Self::Command {
                    program,
                    args_prefix,
                },
                ToolInvocation::Command { argv },
            ) => {
                let Some(inv_prog) = argv.first() else {
                    return false;
                };
                if normalize_command_program(program) != normalize_command_program(inv_prog) {
                    return false;
                }
                let inv_args = &argv[1..];
                inv_args.len() >= args_prefix.len() && inv_args[..args_prefix.len()] == *args_prefix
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

/// Structured representation of a single tool invocation to evaluate.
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
    Command {
        argv: Vec<String>,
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
    /// Conservative default: prompts on file delete/move, remote git, web, and MCP.
    #[default]
    Strict,
    /// Low-friction local development: auto-allows workspace file delete/move and web search;
    /// still prompts on remote git, web fetch, and MCP.
    StandardDev,
    /// High autonomy inside the workspace: auto-allows workspace files, web, and MCP;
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
            "run_command" => {
                self.evaluate(&ToolInvocation::Command {
                    argv: vec!["cargo".into(), "test".into()],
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
            "memory" | "memories" | "load_skill" | "compact" => true,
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
        ToolInvocation::Command { argv } => hard_denied_command(argv),
        _ => None,
    }
}

/// Maximum number of arguments accepted by direct-`argv` command execution.
pub const MAX_COMMAND_ARGV_LEN: usize = 256;

/// Maximum combined UTF-8 byte length across all `argv` tokens.
pub const MAX_COMMAND_ARGV_BYTES: usize = 32 * 1024;

const HARD_DENIED_SHELL_BINARIES: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "csh",
    "tcsh",
    "ksh",
    "ash",
    "cmd",
    "powershell",
    "pwsh",
    "osascript",
];

const HARD_DENIED_WRAPPER_BINARIES: &[&str] = &[
    "sudo",
    "su",
    "doas",
    "env",
    "xargs",
    "nohup",
    "chroot",
    "launchctl",
    "systemctl",
    "pkexec",
    "exec",
];

/// Normalizes a command `program` token while keeping bare `PATH` binaries distinct from
/// workspace-relative executables (`"./gradlew"` stays `"./gradlew"`, `"scripts/check.sh"`
/// normalizes to `"./scripts/check.sh"`, while `"cargo"` stays `"cargo"`).
pub fn normalize_command_program(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.contains('/') {
        return trimmed.to_string();
    }
    let mut rest = trimmed;
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() {
        ".".to_string()
    } else {
        format!("./{rest}")
    }
}

/// Hard-safety validator for direct-`argv` command invocations, enforced in both
/// `PermissionPolicy` and `symphony-exec` (defense-in-depth across local and mTLS RPC paths).
pub fn hard_denied_command(argv: &[String]) -> Option<String> {
    if argv.is_empty() {
        return Some("command argv must contain at least a program name".into());
    }
    if argv.len() > MAX_COMMAND_ARGV_LEN {
        return Some(format!(
            "command argv exceeds maximum length of {MAX_COMMAND_ARGV_LEN} entries"
        ));
    }
    let mut total_bytes = 0usize;
    for tok in argv {
        if tok.contains('\0') {
            return Some("command argv cannot contain NUL bytes".into());
        }
        total_bytes = total_bytes.saturating_add(tok.len());
        if total_bytes > MAX_COMMAND_ARGV_BYTES {
            return Some(format!(
                "command argv exceeds maximum size of {MAX_COMMAND_ARGV_BYTES} bytes"
            ));
        }
    }

    let raw_prog = argv[0].trim();
    if raw_prog.is_empty() {
        return Some("command program cannot be empty".into());
    }
    if raw_prog.contains('\\') {
        return Some(format!(
            "command program `{raw_prog}` cannot contain backslashes; use forward slashes for workspace-relative scripts"
        ));
    }
    if raw_prog.starts_with('/') || raw_prog.starts_with('~') {
        return Some(format!(
            "absolute or home program path `{raw_prog}` is forbidden; use a bare PATH binary or a workspace-relative `./` path"
        ));
    }
    let bytes = raw_prog.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!(
            "drive-qualified program path `{raw_prog}` is forbidden"
        ));
    }

    if raw_prog.contains('/') {
        if raw_prog.ends_with('/') {
            return Some(format!(
                "command program `{raw_prog}` must refer to a file, not a directory"
            ));
        }
        for seg in raw_prog.split('/') {
            if seg == ".." {
                return Some(format!(
                    "command program `{raw_prog}` contains parent traversal `..` outside workspace"
                ));
            }
            if seg == ".git" || seg == ".symphony" {
                return Some(format!(
                    "executing inside reserved metadata directory `{seg}` is forbidden"
                ));
            }
        }
    } else {
        if raw_prog == "." || raw_prog == ".." {
            return Some(format!("invalid command program `{raw_prog}`"));
        }
        if raw_prog.chars().any(char::is_whitespace) {
            return Some(format!(
                "command program `{raw_prog}` cannot contain whitespace; pass arguments as separate argv entries"
            ));
        }
    }

    let basename = raw_prog
        .rsplit('/')
        .next()
        .unwrap_or(raw_prog)
        .to_ascii_lowercase();
    let stem = basename
        .strip_suffix(".exe")
        .or_else(|| basename.strip_suffix(".cmd"))
        .or_else(|| basename.strip_suffix(".bat"))
        .unwrap_or(&basename);

    if stem == "git" {
        return Some(
            "external git commands are disabled by hard safety policy; use the `file` tool with action 'diff', 'snapshot', or 'revert'"
                .into(),
        );
    }
    if HARD_DENIED_SHELL_BINARIES.contains(&stem) {
        return Some(format!(
            "shell binary `{stem}` is blocked by hard safety policy; invoke the target command or script directly via argv"
        ));
    }
    if HARD_DENIED_WRAPPER_BINARIES.contains(&stem) {
        return Some(format!(
            "wrapper/privilege binary `{stem}` is blocked by hard safety policy"
        ));
    }

    None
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
        ToolInvocation::Command { .. } => {
            deny("command execution is not permitted in read-only Plan mode")
        }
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
        ToolInvocation::Command { .. } => match trust_profile {
            TrustProfile::Trusted => allow("command execution allowed by Trusted profile"),
            TrustProfile::Strict | TrustProfile::StandardDev => ask(
                "command execution requires user approval",
                suggest_grant_rule(invocation),
            ),
        },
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
        ToolInvocation::Tool { name } if name == "load_skill" || name == "compact" => {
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
        ToolInvocation::Command { argv } => {
            let prog = argv.first()?.trim();
            if prog.is_empty() {
                return None;
            }
            let norm_prog = normalize_command_program(prog);
            let is_clean_token = |s: &str| {
                !s.is_empty()
                    && s.len() <= 40
                    && !s.starts_with('-')
                    && !s.contains('/')
                    && !s.contains('\\')
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
            };
            let is_script_runner =
                matches!(norm_prog.as_str(), "npm" | "pnpm" | "yarn" | "bun" | "mise");
            let args_prefix = if is_script_runner
                && argv.get(1).map(String::as_str) == Some("run")
                && argv.get(2).is_some_and(|s| is_clean_token(s))
            {
                vec!["run".to_string(), argv[2].clone()]
            } else if let Some(sub) = argv.get(1).filter(|s| is_clean_token(s)) {
                vec![sub.clone()]
            } else {
                Vec::new()
            };
            Some(PermissionMatcher::Command {
                program: norm_prog,
                args_prefix,
            })
        }
        ToolInvocation::Tool { name } => Some(PermissionMatcher::Tool { name: name.clone() }),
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
    fn glob_pattern_matching_handles_edge_cases() {
        assert!(path_glob_matches("**", "a/b/c.rs"));
        assert!(path_glob_matches("src/**", "src/lib.rs"));
        assert!(path_glob_matches("src/**", "src/nested/deep/mod.rs"));
        assert!(!path_glob_matches("src/**", "tests/lib.rs"));
        assert!(path_glob_matches("**/*.rs", "lib.rs"));
        assert!(path_glob_matches("**/*.rs", "crates/core/src/lib.rs"));
        assert!(!path_glob_matches("src/*.rs", "src/nested/lib.rs"));
    }

    #[test]
    fn hard_safety_invariants_cannot_be_overridden_by_allow_rules() {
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
            vec![allow_all_files],
            vec![],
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
        let policy = PermissionPolicy::from_preset(PolicyPreset::Agent).with_rules(
            vec![deny_secrets],
            vec![],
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
    }

    #[test]
    fn plan_preset_blocks_mutations_and_allows_memory() {
        let policy = PermissionPolicy::from_preset(PolicyPreset::Plan);
        assert_eq!(
            policy
                .evaluate(&ToolInvocation::File {
                    action: FileAction::Write,
                    path: "out.txt".into(),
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

        // Strict
        assert_eq!(strict.evaluate(&file_del).decision, PermissionDecision::Ask);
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

        // Trusted
        assert_eq!(
            trusted.evaluate(&file_del).decision,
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
    fn command_matcher_normalizes_programs_and_matches_token_prefixes() {
        let cargo_test = PermissionMatcher::Command {
            program: "cargo".into(),
            args_prefix: vec!["test".into()],
        };
        assert_eq!(cargo_test.to_string(), "command(cargo test *)");
        assert!(cargo_test.matches(&ToolInvocation::Command {
            argv: vec!["cargo".into(), "test".into(), "-p".into(), "core".into()],
        }));
        assert!(!cargo_test.matches(&ToolInvocation::Command {
            argv: vec!["cargo".into(), "testing".into()],
        }));
        assert!(!cargo_test.matches(&ToolInvocation::Command {
            argv: vec!["cargo".into()],
        }));

        // Bare binary stays distinct from workspace-relative script; ./ and subpaths normalize identically.
        let ws_script = PermissionMatcher::Command {
            program: "scripts/check.sh".into(),
            args_prefix: vec![],
        };
        assert_eq!(ws_script.to_string(), "command(./scripts/check.sh *)");
        assert!(ws_script.matches(&ToolInvocation::Command {
            argv: vec!["./scripts/check.sh".into(), "--fast".into()],
        }));
        assert!(!ws_script.matches(&ToolInvocation::Command {
            argv: vec!["check.sh".into()],
        }));

        let bare_gradle = PermissionMatcher::Command {
            program: "gradlew".into(),
            args_prefix: vec![],
        };
        assert!(!bare_gradle.matches(&ToolInvocation::Command {
            argv: vec!["./gradlew".into(), "test".into()],
        }));
    }

    #[test]
    fn command_hard_safety_and_trust_profiles_work_as_designed() {
        let strict = PermissionPolicy::from_preset(PolicyPreset::Agent);
        let standard = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(TrustProfile::StandardDev);
        let trusted = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(TrustProfile::Trusted);
        let plan_trusted = PermissionPolicy::from_preset(PolicyPreset::Plan)
            .with_trust_profile(TrustProfile::Trusted);
        let subagent = PermissionPolicy::from_preset(PolicyPreset::Subagent {
            allow_writes: true,
            owned_files: vec!["src/lib.rs".into()],
        });

        let cargo_test = ToolInvocation::Command {
            argv: vec![
                "cargo".into(),
                "test".into(),
                "-p".into(),
                "symphony-core".into(),
            ],
        };
        let npm_build = ToolInvocation::Command {
            argv: vec!["npm".into(), "run".into(), "build".into()],
        };

        // Strict & StandardDev ask; Trusted allows; Plan & Subagent deny.
        let strict_eval = strict.evaluate(&cargo_test);
        assert_eq!(strict_eval.decision, PermissionDecision::Ask);
        assert_eq!(
            strict_eval.suggested_rule,
            Some(PermissionMatcher::Command {
                program: "cargo".into(),
                args_prefix: vec!["test".into()],
            })
        );
        assert_eq!(
            standard.evaluate(&cargo_test).decision,
            PermissionDecision::Ask
        );
        assert_eq!(
            trusted.evaluate(&cargo_test).decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            plan_trusted.evaluate(&cargo_test).decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            subagent.evaluate(&cargo_test).decision,
            PermissionDecision::Deny
        );

        // Script runner suggestion captures `run <script>`.
        assert_eq!(
            strict.evaluate(&npm_build).suggested_rule,
            Some(PermissionMatcher::Command {
                program: "npm".into(),
                args_prefix: vec!["run".into(), "build".into()],
            })
        );

        // Hard safety blocks shells, wrappers, git, absolute paths, traversal, and whitespace in program even under Trusted + Allow rule.
        let allow_bash = make_rule(
            PermissionScopeLevel::Workspace,
            PermissionMatcher::Command {
                program: "bash".into(),
                args_prefix: vec![],
            },
            PermissionDecision::Allow,
        );
        let trusted_with_rule = trusted.with_rules(vec![], vec![allow_bash], vec![]);
        for blocked in [
            vec!["bash", "-c", "echo hi"],
            vec!["sh", "script.sh"],
            vec!["git", "status"],
            vec!["sudo", "cargo", "test"],
            vec!["env", "cargo", "test"],
            vec!["/usr/bin/cargo", "test"],
            vec!["../outside.sh"],
            vec![".git/hooks/pre-commit"],
            vec!["cargo test"],
        ] {
            let inv = ToolInvocation::Command {
                argv: blocked.into_iter().map(String::from).collect(),
            };
            assert_eq!(
                trusted_with_rule.evaluate(&inv).decision,
                PermissionDecision::Deny,
                "expected hard deny for {inv:?}"
            );
        }
    }
}
