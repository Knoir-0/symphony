use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::{Result, SymphonyError};

const DISABLED_TOOLS_FILE: &str = "disabled_tools.json";

fn default_true() -> bool {
    true
}

/// Logical category of an agent tool for UI grouping and permission scoping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Filesystem,
    Search,
    Edit,
    Command,
    Git,
    Web,
    Skills,
    Memory,
    Orchestration,
    Mcp,
    Custom,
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
    pub permissions: Vec<ToolPermission>,
    /// Whether this tool is available in read-only/Plan mode (its `permissions` only require
    /// `Read`/`Network`; multi-action tools like `file`, `memory`, and `delegate_subtasks` gate
    /// mutating actions per-action via `PermissionPolicy`).
    pub read_only: bool,
    pub requires_code_exec: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_tool_path: Option<String>,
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
    /// Whether this tool is available in read-only/Plan mode (its `permissions` only require
    /// `Read`/`Network`; multi-action tools like `file`, `memory`, and `delegate_subtasks` gate
    /// mutating actions per-action via `PermissionPolicy`).
    pub read_only: bool,
    /// When `false`, outbound web tool (`web`) is hidden.
    pub allow_web_tools: bool,
    /// Legacy opt-in flag retained for backwards compatibility with config/API callers.
    pub allow_git_push: bool,
    /// When `false`, orchestration tools (`symphony_status`, `delegate_subtasks`) are hidden.
    pub allow_delegation: bool,
    /// Optional explicit set of permitted [`ToolPermission`] capabilities.
    /// When `None`, the allowed set is derived from `read_only`, `allow_web_tools`, and `allow_git_push`.
    pub allowed_permissions: Option<Vec<ToolPermission>>,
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

    /// Creates a registry populated with all built-in tools, marking any tool names
    /// in `disabled` as `enabled = false`.
    pub fn with_builtins_and_disabled(disabled: &BTreeSet<String>) -> Self {
        let mut reg = Self::with_builtins();
        reg.apply_disabled_tools(disabled);
        reg
    }

    /// Updates `enabled` on all built-in tools (`mcp_server.is_none()`) based on `disabled`.
    pub fn apply_disabled_tools(&mut self, disabled: &BTreeSet<String>) {
        for tool in self.tools.values_mut() {
            if tool.mcp_server.is_none() {
                tool.enabled = !disabled.contains(&tool.name);
            }
        }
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

    /// Returns tools permitted for read-only (Plan) or writable (Agent) mode.
    pub fn tools_for_mode(&self, read_only_only: bool) -> Vec<ToolDefinition> {
        self.tools_for_filter(&ToolFilter {
            read_only: read_only_only,
            allow_web_tools: false,
            allow_git_push: false,
            allow_delegation: true,
            allowed_permissions: None,
        })
    }

    /// Returns tools permitted under a full [`ToolFilter`] policy (granular permissions,
    /// read-only mode, web opt-in, git push opt-in, and delegation availability).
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

        self.tools
            .values()
            .filter(|t| {
                if !t.enabled {
                    return false;
                }
                if !filter.allow_delegation && t.category == ToolCategory::Orchestration {
                    return false;
                }
                t.has_required_permissions(&effective_permissions)
            })
            .cloned()
            .collect()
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

/// Normalizes legacy split tool calls (`list_dir`, `find_files`, `grep_search`, `grep`,
/// `read_file`, `write_file`, `edit_file`, `delete_file`, `move_file`, `copy_file`,
/// `web_search`, `fetch_url`, `recall_memory`, `save_memory`, `delete_memory`,
/// `list_memories`, `search_memories`), shell-verb aliases (`ls`, `cat`, `mv`, `cp`, `rm`,
/// `restore`), and common singular/plural `file`/`files` and `memory`/`memories` mixups into
/// canonical `files` / `file` / `memories` / `memory` / `web` invocations so smaller local models
/// don't burn turns on name mismatches while still passing through the exact same scoped
/// permission checks.
pub fn normalize_legacy_tool_call(tool_name: &str, arguments: &Value) -> (String, Value) {
    let with_action = |canonical: &str, action: &str| -> (String, Value) {
        let mut obj = arguments.as_object().cloned().unwrap_or_default();
        obj.entry("action".to_string())
            .or_insert_with(|| Value::String(action.to_string()));
        (canonical.to_string(), Value::Object(obj))
    };
    let with_forced_action = |canonical: &str, action: &str| -> (String, Value) {
        let mut obj = arguments.as_object().cloned().unwrap_or_default();
        obj.insert("action".to_string(), Value::String(action.to_string()));
        (canonical.to_string(), Value::Object(obj))
    };
    let has_non_empty = |field: &str| -> bool {
        arguments
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    let normalize_memory_args = |args: &Value| -> Value {
        let mut obj = args.as_object().cloned().unwrap_or_default();
        let has_path = obj
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_path {
            let alias = obj
                .get("key")
                .or_else(|| obj.get("from"))
                .or_else(|| obj.get("source"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            if let Some(p) = alias {
                obj.insert("path".to_string(), Value::String(p));
            }
        }
        let has_dest = obj
            .get("dest_path")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_dest {
            let dest = obj
                .get("to")
                .or_else(|| obj.get("destination"))
                .or_else(|| obj.get("new_key"))
                .or_else(|| obj.get("target_path"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            if let Some(d) = dest {
                obj.insert("dest_path".to_string(), Value::String(d));
            }
        }
        Value::Object(obj)
    };
    let with_memory_action = |action: &str| -> (String, Value) {
        let (_, forced) = with_forced_action("memory", action);
        ("memory".to_string(), normalize_memory_args(&forced))
    };
    let normalize_memory_recall = || -> (String, Value) {
        if has_non_empty("path") || has_non_empty("key") {
            with_memory_action("read")
        } else if has_non_empty("query") {
            with_forced_action("memories", "grep")
        } else if has_non_empty("pattern") {
            with_forced_action("memories", "find")
        } else {
            with_forced_action("memories", "list")
        }
    };

    match tool_name {
        "list_dir" | "ls" => with_action("files", "list"),
        "find_files" => with_action("files", "find"),
        "grep_search" | "grep" => with_action("files", "grep"),
        "read_file" | "cat" => with_action("file", "read"),
        "write_file" => with_action("file", "write"),
        "edit_file" => with_action("file", "edit"),
        "delete_file" | "rm" => with_action("file", "delete"),
        "move_file" | "mv" => with_action("file", "move"),
        "copy_file" | "cp" => with_action("file", "copy"),
        "revert_file" | "restore_file" => with_action("file", "revert"),
        "recall_memory" => normalize_memory_recall(),
        "save_memory" => with_memory_action("write"),
        "delete_memory" => with_memory_action("delete"),
        "move_memory" | "rename_memory" => with_memory_action("move"),
        "copy_memory" => with_memory_action("copy"),
        "list_memories" => with_forced_action("memories", "list"),
        "find_memories" => with_forced_action("memories", "find"),
        "search_memories" | "grep_memories" => with_forced_action("memories", "grep"),
        "web_search" => with_action("web", "search"),
        "fetch_url" => with_action("web", "fetch"),
        "stackoverflow" | "stackoverflow_search" => {
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert(
                "source".to_string(),
                Value::String("stackoverflow".to_string()),
            );
            ("web".to_string(), Value::Object(obj))
        }
        "github_search" | "github_issues" | "github_repos" => {
            let src = if tool_name == "github_repos" {
                "github_repos"
            } else {
                "github_issues"
            };
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert("source".to_string(), Value::String(src.to_string()));
            ("web".to_string(), Value::Object(obj))
        }
        "mdn" | "mdn_search" => {
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert("source".to_string(), Value::String("mdn".to_string()));
            ("web".to_string(), Value::Object(obj))
        }
        "packages" | "crates" | "crates_io" | "cargo" | "npm" | "pypi" => {
            let mut obj = arguments.as_object().cloned().unwrap_or_default();
            obj.insert("action".to_string(), Value::String("search".to_string()));
            obj.insert("source".to_string(), Value::String("packages".to_string()));
            if tool_name != "packages" {
                let eco = match tool_name {
                    "npm" => "npm",
                    "pypi" => "pypi",
                    _ => "cargo",
                };
                obj.entry("ecosystem".to_string())
                    .or_insert_with(|| Value::String(eco.to_string()));
            }
            ("web".to_string(), Value::Object(obj))
        }
        "web" => match arguments.get("action").and_then(Value::as_str) {
            Some("stackoverflow") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert(
                    "source".to_string(),
                    Value::String("stackoverflow".to_string()),
                );
                ("web".to_string(), Value::Object(obj))
            }
            Some("github" | "github_issues") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert(
                    "source".to_string(),
                    Value::String("github_issues".to_string()),
                );
                ("web".to_string(), Value::Object(obj))
            }
            Some("github_repos") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert(
                    "source".to_string(),
                    Value::String("github_repos".to_string()),
                );
                ("web".to_string(), Value::Object(obj))
            }
            Some("mdn") => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert("source".to_string(), Value::String("mdn".to_string()));
                ("web".to_string(), Value::Object(obj))
            }
            Some(act @ ("packages" | "crates" | "crates_io" | "cargo" | "npm" | "pypi")) => {
                let mut obj = arguments.as_object().cloned().unwrap_or_default();
                obj.insert("action".to_string(), Value::String("search".to_string()));
                obj.insert("source".to_string(), Value::String("packages".to_string()));
                if act != "packages" {
                    let eco = match act {
                        "npm" => "npm",
                        "pypi" => "pypi",
                        _ => "cargo",
                    };
                    obj.entry("ecosystem".to_string())
                        .or_insert_with(|| Value::String(eco.to_string()));
                }
                ("web".to_string(), Value::Object(obj))
            }
            Some(_) => ("web".to_string(), arguments.clone()),
            None => {
                let inferred = if arguments
                    .get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    "fetch"
                } else {
                    "search"
                };
                with_action("web", inferred)
            }
        },
        "file" => match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "find" | "grep") => ("files".to_string(), arguments.clone()),
            Some("ls") => with_forced_action("files", "list"),
            Some("cat") => with_forced_action("file", "read"),
            Some("mv") => with_forced_action("file", "move"),
            Some("cp") => with_forced_action("file", "copy"),
            Some("rm") => with_forced_action("file", "delete"),
            Some("restore") => with_forced_action("file", "revert"),
            _ => ("file".to_string(), arguments.clone()),
        },
        "files" => match arguments.get("action").and_then(Value::as_str) {
            Some("ls") => with_forced_action("files", "list"),
            Some("cat") => with_forced_action("file", "read"),
            Some("mv") => with_forced_action("file", "move"),
            Some("cp") => with_forced_action("file", "copy"),
            Some("rm") => with_forced_action("file", "delete"),
            Some("restore") => with_forced_action("file", "revert"),
            Some(
                "read" | "write" | "edit" | "delete" | "move" | "copy" | "diff" | "snapshot"
                | "revert",
            ) => ("file".to_string(), arguments.clone()),
            Some(_) => ("files".to_string(), arguments.clone()),
            None => {
                let inferred = if arguments
                    .get("query")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    "grep"
                } else if arguments
                    .get("pattern")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    "find"
                } else {
                    "list"
                };
                with_action("files", inferred)
            }
        },
        "memory" => match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "ls") => with_forced_action("memories", "list"),
            Some("find") => ("memories".to_string(), arguments.clone()),
            Some("grep" | "search") => with_forced_action("memories", "grep"),
            Some("recall") => normalize_memory_recall(),
            Some("cat") => with_memory_action("read"),
            Some("save") => with_memory_action("write"),
            Some("mv" | "rename") => with_memory_action("move"),
            Some("cp") => with_memory_action("copy"),
            Some("rm") => with_memory_action("delete"),
            _ => ("memory".to_string(), normalize_memory_args(arguments)),
        },
        "memories" => match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "find" | "grep") => ("memories".to_string(), arguments.clone()),
            Some("ls") => with_forced_action("memories", "list"),
            Some("search") => with_forced_action("memories", "grep"),
            Some("recall") => normalize_memory_recall(),
            Some("cat") => with_memory_action("read"),
            Some("save") => with_memory_action("write"),
            Some("mv" | "rename") => with_memory_action("move"),
            Some("cp") => with_memory_action("copy"),
            Some("rm") => with_memory_action("delete"),
            Some("read" | "write" | "edit" | "delete" | "move" | "copy") => {
                ("memory".to_string(), normalize_memory_args(arguments))
            }
            Some(_) => ("memories".to_string(), arguments.clone()),
            None => {
                let inferred = if has_non_empty("query") {
                    "grep"
                } else if has_non_empty("pattern") {
                    "find"
                } else {
                    "list"
                };
                with_action("memories", inferred)
            }
        },
        other => (other.to_string(), arguments.clone()),
    }
}

fn builtin_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "files".into(),
            description: "Read-only workspace search (prefer over ls/find/rg): 'list' dir tree, 'find' paths by glob/substring, or 'grep' regex/text returning file:line matches.".into(),
            category: ToolCategory::Filesystem,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "find", "grep"],
                        "description": "Operation: 'list', 'find', or 'grep'."
                    },
                    "path": { "type": "string", "description": "For 'list': relative dir (default '.'). For 'grep': optional file/dir scope." },
                    "max_depth": { "type": "integer", "description": "For 'list': recursion depth (1-5, default 2)." },
                    "pattern": { "type": "string", "description": "For 'find': glob or substring path pattern." },
                    "max_results": { "type": "integer", "description": "For 'find': max paths (1-300, default 80)." },
                    "query": { "type": "string", "description": "For 'grep': regex or literal query." },
                    "file_glob": { "type": "string", "description": "For 'grep': filename glob filter (e.g. '*.rs')." },
                    "context_lines": { "type": "integer", "description": "For 'grep': surrounding context lines (0-5, default 0)." },
                    "case_sensitive": { "type": "boolean", "description": "For 'grep': case-sensitive (default false)." },
                    "max_matches": { "type": "integer", "description": "For 'grep': max matches (1-200, default 50)." }
                }
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "file".into(),
            description: "Workspace file ops (prefer over cat/sed/mv/cp/rm/git): 'read', 'edit', 'write', 'delete', 'move'/'copy' (path -> dest_path), 'diff', 'snapshot' (hidden rollback point), or 'revert' (restore to baseline or snapshot).".into(),
            category: ToolCategory::Filesystem,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["read", "write", "edit", "delete", "move", "copy", "diff", "snapshot", "revert"],
                        "description": "File operation."
                    },
                    "path": { "type": "string", "description": "Relative file path (optional for 'snapshot' and workspace 'diff')." },
                    "start_line": { "type": "integer", "description": "For 'read': 1-based start line (default 1)." },
                    "end_line": { "type": "integer", "description": "For 'read': 1-based inclusive end line (default start_line + 399)." },
                    "content": { "type": "string", "description": "For 'write': full file contents." },
                    "target": { "type": "string", "description": "For 'edit': exact existing text to replace." },
                    "replacement": { "type": "string", "description": "For 'edit': replacement text." },
                    "edits": {
                        "type": "array",
                        "description": "For 'edit': list of {target, replacement} pairs.",
                        "items": {
                            "type": "object",
                            "required": ["target", "replacement"],
                            "properties": {
                                "target": { "type": "string" },
                                "replacement": { "type": "string" }
                            }
                        }
                    },
                    "dest_path": { "type": "string", "description": "For 'move'/'copy': destination relative path." },
                    "name": { "type": "string", "description": "For 'snapshot': rollback label (default 'latest')." },
                    "snapshot": { "type": "string", "description": "For 'diff'/'revert': snapshot label (default: turn baseline)." }
                }
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: true,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "run_command".into(),
            description: "Run a build/test command or workspace script directly via argv without a shell (no pipes, chaining, or globs). Accepts bare PATH binaries (e.g. [\"cargo\", \"test\"]) or workspace-relative executables (e.g. [\"./scripts/check.sh\", \"--fast\"]). Shells and git are blocked; use `file`/`files` for file ops and diff/snapshot/revert. Slow commands auto-detach to a background job.".into(),
            category: ToolCategory::Command,
            parameters_schema: json!({
                "type": "object",
                "required": ["argv"],
                "properties": {
                    "argv": {
                        "type": "array",
                        "minItems": 1,
                        "items": { "type": "string" },
                        "description": "Program followed by literal arguments, executed directly without a shell (e.g. [\"cargo\", \"test\", \"-p\", \"symphony-core\"])."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional workspace-relative working directory (default '.')."
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "description": "Optional wall-clock timeout in seconds (1-300, default 60)."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "If true, immediately detach into a background job and return a job_id."
                    }
                }
            }),
            permissions: vec![ToolPermission::Execute],
            read_only: false,
            requires_code_exec: true,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "web".into(),
            description: "Search the web, Stack Overflow, GitHub, MDN, or package registries ('search' with source: 'web' | 'stackoverflow' | 'github_issues' | 'github_repos' | 'mdn' | 'packages'), or fetch a public HTTP/HTTPS URL ('fetch'; Stack Overflow questions and GitHub issues/PRs/blobs/READMEs return clean structured text).".into(),
            category: ToolCategory::Web,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["search", "fetch"],
                        "description": "Web operation to perform: 'search' or 'fetch' a URL."
                    },
                    "source": {
                        "type": "string",
                        "enum": ["web", "stackoverflow", "github_issues", "github_repos", "mdn", "packages"],
                        "description": "For 'search': backend (default 'web'). Use 'stackoverflow' for Q&A/errors, 'github_issues' for bugs/PRs, 'github_repos' for repos, 'mdn' for Web/JS/CSS docs, or 'packages' for crates.io/npm/PyPI."
                    },
                    "ecosystem": {
                        "type": "string",
                        "enum": ["cargo", "npm", "pypi"],
                        "description": "For source='packages': package registry (default 'cargo')."
                    },
                    "query": { "type": "string", "description": "For 'search': search query (or exact package name for ecosystem='pypi')." },
                    "max_results": { "type": "integer", "description": "For 'search': max results (1-10, default 5)." },
                    "tags": { "type": "string", "description": "For source='stackoverflow': optional semicolon-separated tags (e.g. 'rust;tokio')." },
                    "repo": { "type": "string", "description": "For source='github_issues': optional 'owner/repo' filter (e.g. 'tokio-rs/tokio')." },
                    "url": { "type": "string", "description": "For 'fetch': public HTTP/HTTPS URL to fetch." },
                    "max_chars": { "type": "integer", "description": "For 'fetch': character cap (500-32000, default 12000)." }
                }
            }),
            permissions: vec![ToolPermission::Read, ToolPermission::Network],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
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
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "memories".into(),
            description: "Read-only workspace memory search (mirrors `files`): 'list' folder/paths, 'find' paths by glob/substring, or 'grep' regex/text returning path:line matches.".into(),
            category: ToolCategory::Memory,
            parameters_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "find", "grep"],
                        "description": "Operation: 'list', 'find', or 'grep'."
                    },
                    "path": { "type": "string", "description": "Optional folder prefix scope (e.g. 'plans/', 'designs/', 'reports/', 'context/')." },
                    "pattern": { "type": "string", "description": "For 'find': glob or substring path pattern (e.g. '*.html', 'auth')." },
                    "query": { "type": "string", "description": "For 'grep': regex or literal query across memory content." },
                    "context_lines": { "type": "integer", "description": "For 'grep': surrounding context lines (0-5, default 0)." },
                    "case_sensitive": { "type": "boolean", "description": "For 'grep': case-sensitive (default false)." },
                    "tag": { "type": "string", "description": "Optional tag filter." },
                    "max_results": { "type": "integer", "description": "Max entries or matches (1-200, default 50)." }
                }
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "memory".into(),
            description: "Workspace memory file ops (mirrors `file`, SQLite + mesh-synced): 'read' (optional start_line/end_line), 'write', 'edit', 'delete', or 'move'/'copy' (path -> dest_path). Organize under plans/, designs/, reports/, context/, or custom folders.".into(),
            category: ToolCategory::Memory,
            parameters_schema: json!({
                "type": "object",
                "required": ["action", "path"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["read", "write", "edit", "delete", "move", "copy"],
                        "description": "Memory file operation."
                    },
                    "path": { "type": "string", "description": "Virtual file path (e.g. 'plans/auth.md', 'designs/ui.html', 'reports/audit.md', 'context/conventions.md')." },
                    "start_line": { "type": "integer", "description": "For 'read': optional 1-based start line." },
                    "end_line": { "type": "integer", "description": "For 'read': optional 1-based inclusive end line." },
                    "content": { "type": "string", "description": "For 'write': full file content (prefer 'edit' for targeted updates)." },
                    "target": { "type": "string", "description": "For 'edit': exact existing text to replace." },
                    "replacement": { "type": "string", "description": "For 'edit': replacement text." },
                    "edits": {
                        "type": "array",
                        "description": "For 'edit': atomic list of {target, replacement} pairs.",
                        "items": {
                            "type": "object",
                            "required": ["target", "replacement"],
                            "properties": {
                                "target": { "type": "string" },
                                "replacement": { "type": "string" }
                            }
                        }
                    },
                    "dest_path": { "type": "string", "description": "For 'move'/'copy': destination virtual file path." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional topic tags for 'write' or 'edit'." }
                }
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "compact".into(),
            description: "Compact conversation history into a concise handoff summary and continue in a fresh context window.".into(),
            category: ToolCategory::Memory,
            parameters_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "symphony_status".into(),
            description: "Inspect Symphony LAN mesh devices/models/thermals ('mesh') or current workspace config/branch ('workspace').".into(),
            category: ToolCategory::Orchestration,
            parameters_schema: json!({
                "type": "object",
                "required": ["scope"],
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": ["mesh", "workspace"],
                        "description": "Which Symphony runtime surface to inspect."
                    },
                    "include_offline": { "type": "boolean", "description": "For 'mesh': include paired offline devices (default true)." },
                    "include_all_workspaces": { "type": "boolean", "description": "For 'workspace': list other registered workspaces (default true)." }
                }
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
        ToolDefinition {
            name: "delegate_subtasks".into(),
            description: "Run 1 to 24 self-contained, fresh-context subagents for independent subtasks and return their combined outputs. Use this for noisy multi-file exploration, codebase audits/reviews, comparisons, or independent scoped work that would otherwise clutter the main conversation context. Keep quick 1-2 file reads inline, and prefer a few well-scoped subtasks over many tiny ones. Subagents are read-only by default; in writable Agent sessions, set `allow_writes: true` with disjoint `target_files` to grant scoped `file` (`write`/`edit`) access to those files. Long delegations may detach to a background job and return a job_id.".into(),
            category: ToolCategory::Orchestration,
            parameters_schema: json!({
                "type": "object",
                "required": ["subtasks"],
                "properties": {
                    "background": {
                        "type": "boolean",
                        "description": "If true, request running subagents in the background so you can continue working while they run."
                    },
                    "allow_writes": {
                        "type": "boolean",
                        "description": "Optional batch default (default false). In writable Agent sessions, setting true grants scoped file write/edit access to each subtask's disjoint target_files."
                    },
                    "single_shot": {
                        "type": "boolean",
                        "description": "Optional batch default. When true on read-only subtasks with self-contained target_files, omits workspace tool schemas for a faster single-turn response."
                    },
                    "subtasks": {
                        "type": "array",
                        "description": "1 to 24 self-contained subtasks to run in fresh isolated contexts.",
                        "items": {
                            "type": "object",
                            "required": ["title", "prompt"],
                            "properties": {
                                "title": { "type": "string", "description": "Short subtask title." },
                                "allow_writes": {
                                    "type": "boolean",
                                    "description": "Optional per-subtask override (default false). When true in a writable Agent session with non-empty disjoint target_files, promotes this subagent from read-only to scoped file write/edit."
                                },
                                "single_shot": {
                                    "type": "boolean",
                                    "description": "Optional. When true on a read-only subtask, disables workspace tool schemas and runs a single-turn response against attached target_files."
                                },
                                "prompt": { "type": "string", "description": "Self-contained instructions for the subagent." },
                                "target_files": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Optional workspace-relative file paths to read and attach as context (supports optional line ranges like 'src/app.js:1-200'; required and must be disjoint across write-enabled subtasks)."
                                }
                            }
                        }
                    }
                }
            }),
            permissions: vec![ToolPermission::Read],
            read_only: true,
            requires_code_exec: false,
            enabled: true,
            mcp_server: None,
            custom_tool_path: None,
        },
    ]
}

/// Returns `true` if `name` matches one of Symphony's built-in agent tools.
pub fn is_builtin_tool_name(name: &str) -> bool {
    let trimmed = name.trim();
    builtin_tool_definitions()
        .iter()
        .any(|def| def.name == trimmed)
}

/// Reads the set of disabled built-in tool names from `<base_dir>/disabled_tools.json`.
/// Returns an empty set if the file does not exist or cannot be parsed.
pub fn load_disabled_tools(base_dir: &Path) -> BTreeSet<String> {
    let path = base_dir.join(DISABLED_TOOLS_FILE);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    match serde_json::from_str::<Vec<String>>(&raw) {
        Ok(names) => names
            .into_iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect(),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "failed parsing disabled tools list");
            BTreeSet::new()
        }
    }
}

/// Persists the enabled/disabled state of a built-in tool in `<base_dir>/disabled_tools.json`.
/// Returns the normalized enabled state.
pub fn set_tool_enabled(base_dir: &Path, name: &str, enabled: bool) -> Result<bool> {
    let clean = name.trim();
    let is_custom = base_dir
        .parent()
        .is_some_and(|p| p.join("tools").join(format!("{clean}.js")).is_file());
    if !is_builtin_tool_name(clean) && !is_custom {
        return Err(SymphonyError::Validation(format!("unknown tool '{clean}'")));
    }
    let mut disabled = load_disabled_tools(base_dir);
    if enabled {
        disabled.remove(clean);
    } else {
        disabled.insert(clean.to_string());
    }
    std::fs::create_dir_all(base_dir)?;
    let path = base_dir.join(DISABLED_TOOLS_FILE);
    let ordered: Vec<&String> = disabled.iter().collect();
    let json = serde_json::to_string_pretty(&ordered)?;
    std::fs::write(&path, json)?;
    Ok(enabled)
}
