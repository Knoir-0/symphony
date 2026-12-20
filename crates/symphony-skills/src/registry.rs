use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::domain::AgentRole;

/// Logical category of an agent tool for UI grouping and permission scoping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Filesystem,
    Search,
    Edit,
    Shell,
    Git,
    Web,
    Skills,
    Memory,
    Orchestration,
    Mcp,
}

/// Granular capability required by an agent tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPermission {
    Read,
    Write,
    Execute,
    Delete,
    Network,
    External,
}

/// Unified schema and metadata for a single agent-callable tool (built-in or MCP).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub category: ToolCategory,
    pub parameters_schema: Value,
    pub allowed_roles: Vec<AgentRole>,
    pub permissions: Vec<ToolPermission>,
    pub read_only: bool,
    pub requires_code_exec: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server: Option<String>,
}

impl ToolDefinition {
    /// Returns `true` if this tool only requires non-mutating read (and optional network) permissions.
    pub fn is_read_only(&self) -> bool {
        !self.permissions.is_empty()
            && self
                .permissions
                .iter()
                .all(|p| matches!(p, ToolPermission::Read | ToolPermission::Network))
    }

    /// Returns `true` if every permission required by this tool is present in `allowed`.
    pub fn has_required_permissions(&self, allowed: &[ToolPermission]) -> bool {
        self.permissions.iter().all(|p| allowed.contains(p))
    }

    /// Converts this tool into an OpenAI-compatible `{"type": "function", "function": {...}}` JSON object
    /// accepted by `llama-server --jinja` `/v1/chat/completions`.
    pub fn to_openai_tool_json(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters_schema,
            }
        })
    }
}

/// Policy filter used to scope tools exposed to a specific agent turn.
#[derive(Debug, Clone, Default)]
pub struct ToolFilter {
    pub role: Option<AgentRole>,
    pub read_only: bool,
    /// When `false`, outbound web tools (`web_search`, `fetch_url`) are hidden.
    pub allow_web_tools: bool,
    /// When `false`, remote-mutating git tools (`git_remote`) are hidden.
    pub allow_git_push: bool,
    /// When `false`, orchestration tools (`symphony_status`, `delegate_subtasks`, `manage_goal`) are hidden.
    pub allow_delegation: bool,
    /// Optional explicit set of permitted [`ToolPermission`] capabilities.
    /// When `None`, the allowed set is derived from `read_only`, `allow_web_tools`, and `allow_git_push`.
    pub allowed_permissions: Option<Vec<ToolPermission>>,
    /// Optional preferred tool names (e.g. from active skills' `recommended_tools`) used to trim
    /// non-essential tools on small local models.
    pub preferred_tools: Option<Vec<String>>,
}

/// Central registry of all built-in Symphony tools and dynamically connected MCP tools.
#[derive(Debug, Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, ToolDefinition>,
}

impl ToolRegistry {
    /// Creates a registry populated with all built-in Symphony autonomous agent tools.
    pub fn with_builtins() -> Self {
        let mut reg = Self::default();
        for def in builtin_tool_definitions() {
            reg.register(def);
        }
        reg
    }

    pub fn register(&mut self, def: ToolDefinition) {
        self.tools.insert(def.name.clone(), def);
    }

    pub fn unregister_mcp_server(&mut self, server_name: &str) {
        self.tools
            .retain(|_, t| t.mcp_server.as_deref() != Some(server_name));
    }

    pub fn get(&self, name: &str) -> Option<&ToolDefinition> {
        self.tools.get(name)
    }

    pub fn list_all(&self) -> Vec<ToolDefinition> {
        self.tools.values().cloned().collect()
    }

    /// Returns tools permitted for a specific `AgentRole`, optionally restricted to read-only tools
    /// (used by Mission Control's `Plan` read-only mode or Researcher agents).
    pub fn tools_for_role(&self, role: AgentRole, read_only_only: bool) -> Vec<ToolDefinition> {
        self.tools_for_filter(&ToolFilter {
            role: Some(role),
            read_only: read_only_only,
            allow_web_tools: false,
            allow_git_push: false,
            allow_delegation: true,
            allowed_permissions: None,
            preferred_tools: None,
        })
    }

    /// Returns tools permitted under a full [`ToolFilter`] policy (role, granular permissions,
    /// read-only mode, web opt-in, git push opt-in, delegation availability, and optional
    /// small-model tool trimming).
    pub fn tools_for_filter(&self, filter: &ToolFilter) -> Vec<ToolDefinition> {
        let effective_permissions: Vec<ToolPermission> =
            if let Some(explicit) = &filter.allowed_permissions {
                explicit.clone()
            } else {
                let mut perms = vec![ToolPermission::Read];
                if !filter.read_only {
                    perms.push(ToolPermission::Write);
                    perms.push(ToolPermission::Execute);
                    perms.push(ToolPermission::Delete);
                }
                if filter.allow_web_tools {
                    perms.push(ToolPermission::Network);
                }
                if !filter.read_only && filter.allow_git_push {
                    perms.push(ToolPermission::External);
                }
                perms
            };

        let mut selected: Vec<ToolDefinition> = self
            .tools
            .values()
            .filter(|t| {
                if let Some(role) = filter.role {
                    if !t.allowed_roles.contains(&role) {
                        return false;
                    }
                }
                if !filter.allow_delegation && t.category == ToolCategory::Orchestration {
                    return false;
                }
                t.has_required_permissions(&effective_permissions)
            })
            .cloned()
            .collect();

        if let Some(preferred) = &filter.preferred_tools {
            if !preferred.is_empty() {
                const ALWAYS_KEEP: &[&str] = &[
                    "list_dir",
                    "find_files",
                    "read_file",
                    "grep_search",
                    "edit_file",
                    "write_file",
                    "run_shell",
                    "load_skill",
                    "memory",
                    "compact_context",
                    "ask_user",
                ];
                selected.retain(|t| {
                    ALWAYS_KEEP.contains(&t.name.as_str())
                        || preferred.iter().any(|p| p == &t.name)
                        || t.category == ToolCategory::Mcp
                });
            }
        }
        selected
    }

    /// Serializes a subset of tools into OpenAI `/v1/chat/completions` `tools` array format.
    pub fn to_openai_tools_json(tools: &[ToolDefinition]) -> Vec<Value> {
        tools
            .iter()
            .map(ToolDefinition::to_openai_tool_json)
            .collect()
    }

    /// Formats a compact, token-efficient XML tool-calling specification for smaller local GGUFs (3B–8B)
    /// or backends without native `--jinja` JSON tool calling.
    pub fn to_xml_tool_instructions(tools: &[ToolDefinition]) -> String {
        let mut out = String::from(
            "You have access to tools. To call a tool, emit an XML block with valid JSON arguments:\n\
             <tool_call name=\"tool_name\">{\"param\": \"value\"}</tool_call>\n\
             You may emit multiple <tool_call> blocks in one turn. Wait for tool results before giving your final answer.\n\n\
             Available Tools:\n",
        );
        for t in tools {
            let props = t
                .parameters_schema
                .get("properties")
                .and_then(Value::as_object)
                .map(|m| m.keys().map(String::as_str).collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            out.push_str(&format!("- `{}` ({}): {}\n", t.name, props, t.description));
        }
        out
    }
}

fn all_roles() -> Vec<AgentRole> {
    vec![
        AgentRole::Conductor,
        AgentRole::Researcher,
        AgentRole::Coder,
        AgentRole::Verifier,
    ]
}

fn writer_roles() -> Vec<AgentRole> {
    vec![AgentRole::Conductor, AgentRole::Coder]
}

fn builtin_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "list_dir".into(),
            description: "List files and subdirectories inside a relative workspace directory.".into(),
            category: ToolCategory::Filesystem,
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Relative directory path (default '.')." },
                    "max_depth": { "type": "integer", "description": "Directory recursion depth (1-5, default 2)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "find_files".into(),
            description: "Find tracked or source files matching a glob or substring pattern (e.g. '*.rs', 'auth').".into(),
            category: ToolCategory::Search,
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob or substring pattern to match relative file paths." },
                    "max_results": { "type": "integer", "description": "Maximum number of paths to return (default 80)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "read_file".into(),
            description: "Read a file with line numbers. Specify start_line and end_line for large files.".into(),
            category: ToolCategory::Filesystem,
            parameters_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Relative path to the file inside the workspace." },
                    "start_line": { "type": "integer", "description": "1-based start line (default 1)." },
                    "end_line": { "type": "integer", "description": "1-based inclusive end line (default start_line + 399)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "grep_search".into(),
            description: "Search for a text or regex pattern across the codebase and return matching file:line results.".into(),
            category: ToolCategory::Search,
            parameters_schema: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "Search pattern or literal string." },
                    "path": { "type": "string", "description": "Optional relative file or directory to scope the search." },
                    "file_glob": { "type": "string", "description": "Optional filename glob filter (e.g. '*.rs', '*.tsx')." },
                    "context_lines": { "type": "integer", "description": "Optional lines of surrounding context (0-5, default 0)." },
                    "case_sensitive": { "type": "boolean", "description": "Case-sensitive search (default false)." },
                    "max_matches": { "type": "integer", "description": "Max matches to return globally (default 50)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "edit_file".into(),
            description: "Surgically edit an existing file by replacing exact target text with replacement text (or pass an 'edits' array).".into(),
            category: ToolCategory::Edit,
            parameters_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Relative file path to edit." },
                    "target": { "type": "string", "description": "Exact existing text to replace." },
                    "replacement": { "type": "string", "description": "Replacement text." },
                    "edits": {
                        "type": "array",
                        "description": "Optional list of {target, replacement} pairs.",
                        "items": {
                            "type": "object",
                            "required": ["target", "replacement"],
                            "properties": {
                                "target": { "type": "string" },
                                "replacement": { "type": "string" }
                            }
                        }
                    }
                }
            }),
            allowed_roles: writer_roles(),
            permissions: vec![ToolPermission::Write],
            read_only: false,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "write_file".into(),
            description: "Create a new file or completely overwrite an existing file inside the workspace.".into(),
            category: ToolCategory::Edit,
            parameters_schema: json!({
                "type": "object",
                "required": ["path", "content"],
                "properties": {
                    "path": { "type": "string", "description": "Relative file path." },
                    "content": { "type": "string", "description": "Full file contents." }
                }
            }),
            allowed_roles: writer_roles(),
            permissions: vec![ToolPermission::Write],
            read_only: false,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "run_shell".into(),
            description: "Execute a bounded non-interactive shell command inside the workspace (builds, tests, linters, scripts, file moves/deletes, tooling). Long commands may detach to a background job and return a job_id.".into(),
            category: ToolCategory::Shell,
            parameters_schema: json!({
                "type": "object",
                "required": ["command"],
                "properties": {
                    "command": { "type": "string", "description": "Shell command to execute." },
                    "timeout_secs": { "type": "integer", "description": "Timeout in seconds (default 60, max 300)." },
                    "background": { "type": "boolean", "description": "If true, immediately run in the background and return a job_id so you can continue working." }
                }
            }),
            allowed_roles: vec![AgentRole::Conductor, AgentRole::Coder, AgentRole::Verifier],
            permissions: vec![
                ToolPermission::Write,
                ToolPermission::Execute,
                ToolPermission::Delete,
            ],
            read_only: false,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "git_read".into(),
            description: "Read-only git inspection for the workspace: status, diff, show commit, log, or blame.".into(),
            category: ToolCategory::Git,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["status", "diff", "show", "log", "blame"],
                        "description": "Git inspection operation to perform."
                    },
                    "path": { "type": "string", "description": "Relative file path (required for 'blame'; optional filter for 'diff'/'log')." },
                    "staged": { "type": "boolean", "description": "For 'diff': show staged changes (default false)." },
                    "base_ref": { "type": "string", "description": "For 'diff': git ref to diff against (e.g. 'HEAD~1', 'main')." },
                    "rev": { "type": "string", "description": "For 'show': commit hash or git ref (e.g. 'HEAD', 'abc1234')." },
                    "stat_only": { "type": "boolean", "description": "For 'show': return only commit message and --stat summary (default false)." },
                    "limit": { "type": "integer", "description": "For 'log': number of commits (1-50, default 15)." },
                    "start_line": { "type": "integer", "description": "For 'blame': 1-based start line (default 1)." },
                    "end_line": { "type": "integer", "description": "For 'blame': 1-based end line (default start_line + 60)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "git_commit".into(),
            description: "Stage all changes in the isolated worktree and create a git commit.".into(),
            category: ToolCategory::Git,
            parameters_schema: json!({
                "type": "object",
                "required": ["message"],
                "properties": {
                    "message": { "type": "string", "description": "Commit message." }
                }
            }),
            allowed_roles: writer_roles(),
            permissions: vec![ToolPermission::Write],
            read_only: false,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "git_remote".into(),
            description: "Push the current branch to a git remote or open a GitHub Pull Request via `gh` CLI.".into(),
            category: ToolCategory::Git,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["push", "create_pr"],
                        "description": "Remote git action: 'push' to push a branch, or 'create_pr' to open a GitHub PR."
                    },
                    "remote": { "type": "string", "description": "For 'push': remote name (default 'origin')." },
                    "branch": { "type": "string", "description": "For 'push': optional branch name." },
                    "set_upstream": { "type": "boolean", "description": "For 'push': set upstream tracking (default true)." },
                    "title": { "type": "string", "description": "For 'create_pr': PR title." },
                    "body": { "type": "string", "description": "For 'create_pr': Markdown PR description." },
                    "base": { "type": "string", "description": "For 'create_pr': target base branch." },
                    "draft": { "type": "boolean", "description": "For 'create_pr': create as draft PR (default false)." }
                }
            }),
            allowed_roles: writer_roles(),
            permissions: vec![ToolPermission::Write, ToolPermission::External],
            read_only: false,
            requires_code_exec: true,
            mcp_server: None,
        },
        ToolDefinition {
            name: "web_search".into(),
            description: "Search the web for documentation, error messages, API references, or solutions.".into(),
            category: ToolCategory::Web,
            parameters_schema: json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string", "description": "Search query." },
                    "max_results": { "type": "integer", "description": "Max results (1-10, default 5)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read, ToolPermission::Network],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "fetch_url".into(),
            description: "Fetch a web page or raw documentation URL and return cleaned readable text.".into(),
            category: ToolCategory::Web,
            parameters_schema: json!({
                "type": "object",
                "required": ["url"],
                "properties": {
                    "url": { "type": "string", "description": "HTTP/HTTPS URL to fetch." },
                    "max_chars": { "type": "integer", "description": "Character cap (default 12000)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read, ToolPermission::Network],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "load_skill".into(),
            description: "Load the full instructions and workflow of a named SKILL.md playbook from the Symphony skill catalog.".into(),
            category: ToolCategory::Skills,
            parameters_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string", "description": "Exact skill name from the available skills list." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "memory".into(),
            description: "Save, recall, or delete memory notes in SQLite. Use scope 'conversation' (default) for working notes/plans that survive compaction, or 'workspace' for durable repo conventions shared across chats.".into(),
            category: ToolCategory::Memory,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["save", "recall", "delete"],
                        "description": "Memory operation to perform."
                    },
                    "key": { "type": "string", "description": "Short unique memory key (required for 'save' and 'delete')." },
                    "content": { "type": "string", "description": "Concise technical note to remember (required for 'save')." },
                    "query": { "type": "string", "description": "Optional keyword filter for 'recall'." },
                    "scope": {
                        "type": "string",
                        "enum": ["conversation", "workspace", "all"],
                        "description": "Memory scope: 'conversation' (default for save/delete), 'workspace', or 'all' (default for recall)."
                    },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional topic tags for 'save'." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "compact_context".into(),
            description: "Compact older conversation turns and tool outputs into a concise working summary to free up context window space during long multi-step tasks. Call this proactively when context usage gets high or after completing a phase of work.".into(),
            category: ToolCategory::Memory,
            parameters_schema: json!({
                "type": "object",
                "required": ["summary"],
                "properties": {
                    "summary": {
                        "type": "string",
                        "description": "High-signal working summary of everything learned, files read/edited, key findings, current state, and next steps to preserve after older turns are cleared."
                    },
                    "keep_recent_messages": {
                        "type": "integer",
                        "description": "Optional number of recent non-tool text messages to preserve verbatim (default 0, max 4)."
                    }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "symphony_status".into(),
            description: "Inspect Symphony LAN mesh devices/models/thermals ('mesh'), current workspace config/branch/worktree ('workspace'), or autonomous coding goals & task DAG status ('goals').".into(),
            category: ToolCategory::Orchestration,
            parameters_schema: json!({
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["mesh", "workspace", "goals"],
                        "description": "Which Symphony runtime surface to inspect."
                    },
                    "include_offline": { "type": "boolean", "description": "For 'mesh': include paired offline devices (default true)." },
                    "include_all_workspaces": { "type": "boolean", "description": "For 'workspace': list other registered workspaces (default true)." },
                    "goal_id": { "type": "string", "description": "For 'goals': optional coding goal UUID to inspect in detail." },
                    "all_workspaces": { "type": "boolean", "description": "For 'goals': include goals across all workspaces (default false)." },
                    "limit": { "type": "integer", "description": "For 'goals': max goals to list when goal_id is omitted (1-30, default 10)." }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "delegate_subtasks".into(),
            description: "Fan out 1 to 24 independent subagent tasks concurrently across connected Symphony LAN devices (idle/warm peers), automatically paced to fleet capacity, and return their combined outputs. Prefer this over serial local reads whenever a task spans 2+ independent files, crates, modules, or analysis angles (audits, reviews, comparisons, architecture exploration) and idle peers are available. Coder subtasks (`role: 'coder'`) automatically receive scoped `write_file`/`edit_file` access to their disjoint `target_files` in writable sessions (set `allow_writes: false` to keep a coder read-only). Long delegations may detach to a background job and return a job_id.".into(),
            category: ToolCategory::Orchestration,
            parameters_schema: json!({
                "type": "object",
                "required": ["subtasks"],
                "properties": {
                    "background": {
                        "type": "boolean",
                        "description": "If true, immediately start subagents in the background and return a job_id so you can continue working."
                    },
                    "allow_writes": {
                        "type": "boolean",
                        "description": "Optional batch default (default false). When true, 'coder' subtasks in this batch may edit/write ONLY their own disjoint target_files."
                    },
                    "single_shot": {
                        "type": "boolean",
                        "description": "Optional batch default. When true on 'researcher' subtasks with self-contained target_files, omits workspace tool schemas for faster single-turn prefill on small/edge peers."
                    },
                    "subtasks": {
                        "type": "array",
                        "description": "1 to 24 independent subtasks to run concurrently across connected mesh devices (automatically paced to fleet capacity).",
                        "items": {
                            "type": "object",
                            "required": ["title", "prompt"],
                            "properties": {
                                "title": { "type": "string", "description": "Short subtask title." },
                                "role": { "type": "string", "description": "Optional role: 'researcher' (default) or 'coder'." },
                                "allow_writes": {
                                    "type": "boolean",
                                    "description": "Optional (default false). Only valid when role is 'coder' and target_files is non-empty and disjoint from other write-enabled subtasks."
                                },
                                "single_shot": {
                                    "type": "boolean",
                                    "description": "Optional. When true on a 'researcher' subtask, disables workspace tool schemas and runs a single-turn response against attached target_files."
                                },
                                "prompt": { "type": "string", "description": "Self-contained instructions for the subagent." },
                                "target_files": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Optional workspace-relative file paths to read and attach as context (supports optional line ranges like 'src/app.js:1-200' for chunking large files onto small-context peers; required and must be disjoint across write-enabled coder subtasks)."
                                }
                            }
                        }
                    }
                }
            }),
            allowed_roles: all_roles(),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "manage_goal".into(),
            description: "Manage Autonomous Coding Goals: escalate a multi-file task into an isolated worktree goal ('escalate'), request follow-up revisions on an existing goal ('revise'), or start queued goals ('run_queued').".into(),
            category: ToolCategory::Orchestration,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["escalate", "revise", "run_queued"],
                        "description": "Goal lifecycle action to perform."
                    },
                    "title": { "type": "string", "description": "For 'escalate': short goal title." },
                    "prompt": { "type": "string", "description": "For 'escalate': detailed implementation instructions and acceptance criteria." },
                    "goal_id": { "type": "string", "description": "For 'revise': UUID of the existing coding goal to revise." },
                    "revision_prompt": { "type": "string", "description": "For 'revise': specific follow-up changes, fixes, or review feedback to apply." },
                    "test_command_override": { "type": "string", "description": "Optional verification test command override for 'escalate' or 'revise'." },
                    "queue_only": { "type": "boolean", "description": "For 'escalate': queue without starting immediately (default false)." }
                }
            }),
            allowed_roles: vec![AgentRole::Conductor],
            permissions: vec![ToolPermission::Write],
            read_only: false,
            requires_code_exec: false,
            mcp_server: None,
        },
        ToolDefinition {
            name: "ask_user".into(),
            description: "Queue 1 to 5 blocking questions for the user to answer (single-select, multi-select, or custom free-text). Ends the current turn until the user submits their answers.".into(),
            category: ToolCategory::Skills,
            parameters_schema: json!({
                "type": "object",
                "required": ["questions"],
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 5,
                        "description": "Ordered list of questions for the user to answer before continuing.",
                        "items": {
                            "type": "object",
                            "required": ["question"],
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "Clear, concise question text."
                                },
                                "multi_select": {
                                    "type": "boolean",
                                    "description": "If true, user may select multiple options (default false)."
                                },
                                "options": {
                                    "type": "array",
                                    "description": "Optional suggested choices. The UI always provides a custom free-text reply option.",
                                    "items": {
                                        "type": "object",
                                        "required": ["label"],
                                        "properties": {
                                            "label": { "type": "string", "description": "Short choice label." },
                                            "description": { "type": "string", "description": "Optional brief explanation of this choice." }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
            allowed_roles: vec![AgentRole::Conductor],
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            mcp_server: None,
        },
    ]
}
