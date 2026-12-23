use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use boa_engine::{Context, Source};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::domain::AgentRole;
use symphony_core::{Result, SymphonyError};

use crate::registry::{
    is_builtin_tool_name, ToolCategory, ToolDefinition, ToolPermission, ToolRegistry,
};

const MAX_TOOL_SOURCE_BYTES: usize = 256 * 1024;
const METADATA_LOOP_LIMIT: u64 = 50_000;
const METADATA_RECURSION_LIMIT: usize = 128;

/// Returns the default global directory for user-authored JavaScript tools (`<data_dir>/tools`).
pub fn default_global_tools_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools")
}

/// Parsed single-file custom JavaScript tool document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomToolDocument {
    pub name: String,
    pub description: String,
    pub parameters_schema: Value,
    pub permissions: Vec<ToolPermission>,
    pub allowed_roles: Vec<AgentRole>,
    pub requires_code_exec: bool,
    pub enabled: bool,
    pub source_path: Option<String>,
    pub source: String,
}

impl CustomToolDocument {
    pub fn to_tool_definition(&self) -> ToolDefinition {
        let read_only = !self.permissions.is_empty()
            && self
                .permissions
                .iter()
                .all(|p| matches!(p, ToolPermission::Read | ToolPermission::Network));
        ToolDefinition {
            name: self.name.clone(),
            description: self.description.clone(),
            category: ToolCategory::Custom,
            parameters_schema: self.parameters_schema.clone(),
            allowed_roles: self.allowed_roles.clone(),
            permissions: self.permissions.clone(),
            read_only,
            requires_code_exec: self.requires_code_exec,
            enabled: self.enabled,
            mcp_server: None,
            custom_tool_path: self.source_path.clone(),
        }
    }
}

/// Validates a custom tool slug (`[a-z][a-z0-9_]{0,63}`), rejecting collisions with built-ins or MCP prefixes.
pub fn validate_custom_tool_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(SymphonyError::Validation(
            "custom tool name must be 1..=64 characters".into(),
        ));
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return Err(SymphonyError::Validation(
            "custom tool name is empty".into(),
        ));
    };
    if !first.is_ascii_lowercase()
        || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(SymphonyError::Validation(format!(
            "custom tool name '{trimmed}' must start with a lowercase letter and use only [a-z0-9_]"
        )));
    }
    if trimmed.starts_with("mcp__") {
        return Err(SymphonyError::Validation(
            "custom tool name cannot start with reserved prefix 'mcp__'".into(),
        ));
    }
    if is_builtin_tool_name(trimmed) {
        return Err(SymphonyError::Validation(format!(
            "custom tool name '{trimmed}' conflicts with a built-in Symphony tool"
        )));
    }
    Ok(trimmed.to_string())
}

/// Strips top-level `export ` modifiers (`export const`, `export let`, `export var`, `export function`,
/// `export async function`) so single-file ES-module-style tools can execute cleanly inside a sandboxed
/// Boa script wrapper without needing an external module loader.
pub fn strip_top_level_exports(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        let trimmed_start = line.trim_start_matches([' ', '\t']);
        let indent_len = line.len() - trimmed_start.len();
        if let Some(rest) = trimmed_start.strip_prefix("export ") {
            let rest_trimmed = rest.trim_start_matches([' ', '\t']);
            if rest_trimmed.starts_with("const ")
                || rest_trimmed.starts_with("let ")
                || rest_trimmed.starts_with("var ")
                || rest_trimmed.starts_with("function ")
                || rest_trimmed.starts_with("function(")
                || rest_trimmed.starts_with("async ")
            {
                out.push_str(&line[..indent_len]);
                out.push_str(rest);
                continue;
            }
        }
        out.push_str(line);
    }
    out
}

fn default_all_roles() -> Vec<AgentRole> {
    vec![
        AgentRole::Conductor,
        AgentRole::Researcher,
        AgentRole::Coder,
        AgentRole::Verifier,
    ]
}

fn parse_permission_str(raw: &str) -> Result<ToolPermission> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read" => Ok(ToolPermission::Read),
        "write" => Ok(ToolPermission::Write),
        "execute" => Ok(ToolPermission::Execute),
        "delete" => Ok(ToolPermission::Delete),
        "network" => Ok(ToolPermission::Network),
        "external" => Ok(ToolPermission::External),
        other => Err(SymphonyError::Validation(format!(
            "unknown custom tool permission '{other}' (expected read|write|execute|delete|network|external)"
        ))),
    }
}

fn parse_role_str(raw: &str) -> Result<AgentRole> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "conductor" | "planner" => Ok(AgentRole::Conductor),
        "coder" => Ok(AgentRole::Coder),
        "verifier" => Ok(AgentRole::Verifier),
        "researcher" => Ok(AgentRole::Researcher),
        other => Err(SymphonyError::Validation(format!(
            "unknown custom tool role '{other}' (expected conductor|coder|verifier|researcher)"
        ))),
    }
}

/// Evaluates a single-file custom JS tool in a zero-I/O Boa context to extract and validate
/// `export const tool = { ... }` and verify that `export function run(args, ctx)` is defined.
pub fn parse_custom_tool_source(
    source: &str,
    source_path: Option<String>,
    enabled: bool,
) -> Result<CustomToolDocument> {
    if source.trim().is_empty() {
        return Err(SymphonyError::Validation(
            "custom tool source cannot be empty".into(),
        ));
    }
    if source.len() > MAX_TOOL_SOURCE_BYTES {
        return Err(SymphonyError::Validation(format!(
            "custom tool source exceeds {} KB limit",
            MAX_TOOL_SOURCE_BYTES / 1024
        )));
    }

    let stripped = strip_top_level_exports(source);
    let probe = format!(
        "(function() {{\n{stripped}\nreturn {{ tool: (typeof tool === 'undefined' ? null : tool), hasRun: (typeof run === 'function') }};\n}})();"
    );

    let mut ctx = Context::default();
    ctx.runtime_limits_mut()
        .set_loop_iteration_limit(METADATA_LOOP_LIMIT);
    ctx.runtime_limits_mut()
        .set_recursion_limit(METADATA_RECURSION_LIMIT);

    let js_val = ctx
        .eval(Source::from_bytes(probe.as_bytes()))
        .map_err(|e| SymphonyError::Validation(format!("failed to parse custom JS tool: {e}")))?;
    let json_val = js_val.to_json(&mut ctx).map_err(|e| {
        SymphonyError::Validation(format!("failed to serialize custom tool metadata: {e}"))
    })?;

    let has_run = json_val
        .get("hasRun")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !has_run {
        return Err(SymphonyError::Validation(
            "custom tool must define `export function run(args, ctx)`".into(),
        ));
    }

    let meta = json_val
        .get("tool")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SymphonyError::Validation(
                "custom tool must export a `tool` metadata object (`export const tool = { ... }`)"
                    .into(),
            )
        })?;

    let raw_name = meta
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| SymphonyError::Validation("`tool.name` must be a string".into()))?;
    let name = validate_custom_tool_name(raw_name)?;

    let description = meta
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            SymphonyError::Validation("`tool.description` must be a non-empty string".into())
        })?
        .to_string();

    let parameters_schema = match meta.get("parameters") {
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            return Err(SymphonyError::Validation(
                "`tool.parameters` must be a JSON Schema object".into(),
            ));
        }
        None => json!({ "type": "object", "properties": {} }),
    };

    let permissions: Vec<ToolPermission> = match meta.get("permissions") {
        Some(Value::Array(items)) if !items.is_empty() => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item.as_str().ok_or_else(|| {
                    SymphonyError::Validation("`tool.permissions` entries must be strings".into())
                })?;
                let perm = parse_permission_str(s)?;
                if !out.contains(&perm) {
                    out.push(perm);
                }
            }
            out
        }
        Some(Value::Array(_)) | None => vec![ToolPermission::Read],
        Some(_) => {
            return Err(SymphonyError::Validation(
                "`tool.permissions` must be an array of strings".into(),
            ));
        }
    };

    let allowed_roles: Vec<AgentRole> = match meta.get("roles") {
        Some(Value::Array(items)) if !items.is_empty() => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item.as_str().ok_or_else(|| {
                    SymphonyError::Validation("`tool.roles` entries must be strings".into())
                })?;
                let role = parse_role_str(s)?;
                if !out.contains(&role) {
                    out.push(role);
                }
            }
            out
        }
        Some(Value::Array(_)) | None => default_all_roles(),
        Some(_) => {
            return Err(SymphonyError::Validation(
                "`tool.roles` must be an array of strings".into(),
            ));
        }
    };

    let requires_code_exec = permissions.contains(&ToolPermission::Execute);

    Ok(CustomToolDocument {
        name,
        description,
        parameters_schema,
        permissions,
        allowed_roles,
        requires_code_exec,
        enabled,
        source_path,
        source: source.to_string(),
    })
}

/// Discovered catalog of global user-authored custom JavaScript tools.
#[derive(Debug, Clone, Default)]
pub struct CustomToolCatalog {
    tools: BTreeMap<String, CustomToolDocument>,
}

impl CustomToolCatalog {
    pub fn discover(global_tools_dir: &Path, disabled_tools: &BTreeSet<String>) -> Self {
        let mut catalog = Self::default();
        let Ok(entries) = std::fs::read_dir(global_tools_dir) else {
            return catalog;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
            })
            .collect();
        paths.sort();

        for path in paths {
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let path_str = path.display().to_string();
            match parse_custom_tool_source(&source, Some(path_str.clone()), true) {
                Ok(mut doc) => {
                    doc.enabled = !disabled_tools.contains(&doc.name);
                    catalog.tools.insert(doc.name.clone(), doc);
                }
                Err(err) => {
                    tracing::warn!(path = %path_str, error = %err, "skipping invalid custom JS tool");
                }
            }
        }
        catalog
    }

    pub fn list(&self) -> Vec<CustomToolDocument> {
        self.tools.values().cloned().collect()
    }

    pub fn get(&self, name: &str) -> Option<&CustomToolDocument> {
        self.tools.get(name)
    }

    pub fn sync_into_registry(&self, registry: &mut ToolRegistry) {
        for doc in self.tools.values() {
            registry.register(doc.to_tool_definition());
        }
    }
}

/// Validates and writes a single-file custom JS tool to `<global_tools_dir>/<name>.js`.
pub fn save_custom_tool(global_tools_dir: &Path, source: &str) -> Result<CustomToolDocument> {
    let parsed = parse_custom_tool_source(source, None, true)?;
    std::fs::create_dir_all(global_tools_dir)?;
    let target = global_tools_dir.join(format!("{}.js", parsed.name));
    std::fs::write(&target, source)?;
    Ok(CustomToolDocument {
        source_path: Some(target.display().to_string()),
        ..parsed
    })
}

/// Deletes `<global_tools_dir>/<name>.js` if it exists.
pub fn delete_custom_tool(global_tools_dir: &Path, name: &str) -> Result<bool> {
    let clean = validate_custom_tool_name(name)?;
    let target = global_tools_dir.join(format!("{clean}.js"));
    if target.is_file() {
        std::fs::remove_file(&target)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_JS: &str = r#"
export const tool = {
  name: "semver_diff",
  description: "Compare two semver versions",
  permissions: ["read"],
  roles: ["coder", "planner"],
  parameters: {
    type: "object",
    properties: {
      from: { type: "string" },
      to: { type: "string" }
    },
    required: ["from", "to"]
  }
};

export function run(args, ctx) {
  return { from: args.from, to: args.to };
}
"#;

    #[test]
    fn parses_saves_discovers_and_deletes_custom_tool() {
        let tmp = tempfile::tempdir().unwrap();
        let tools_dir = default_global_tools_dir(tmp.path());

        let saved = save_custom_tool(&tools_dir, SAMPLE_JS).unwrap();
        assert_eq!(saved.name, "semver_diff");
        assert_eq!(saved.permissions, vec![ToolPermission::Read]);
        assert!(!saved.requires_code_exec);
        assert!(saved.source_path.is_some());

        let mut disabled = BTreeSet::new();
        disabled.insert("semver_diff".to_string());
        let catalog = CustomToolCatalog::discover(&tools_dir, &disabled);
        let doc = catalog.get("semver_diff").unwrap();
        assert!(!doc.enabled);

        let mut reg = ToolRegistry::with_builtins();
        catalog.sync_into_registry(&mut reg);
        let def = reg.get("semver_diff").unwrap();
        assert_eq!(def.category, ToolCategory::Custom);
        assert!(!def.enabled);

        assert!(delete_custom_tool(&tools_dir, "semver_diff").unwrap());
        assert!(!delete_custom_tool(&tools_dir, "semver_diff").unwrap());
    }

    #[test]
    fn rejects_builtin_name_collision_and_missing_run() {
        let bad_collision = r#"
export const tool = { name: "file", description: "shadow" };
export function run() { return {}; }
"#;
        assert!(parse_custom_tool_source(bad_collision, None, true).is_err());

        let missing_run = r#"
export const tool = { name: "no_run_fn", description: "missing run" };
"#;
        assert!(parse_custom_tool_source(missing_run, None, true).is_err());
    }
}
