use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::domain::AgentRole;
use symphony_core::{Result, SymphonyError};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::registry::{ToolCategory, ToolDefinition, ToolRegistry};

/// Transport configuration for an external Model Context Protocol (MCP) server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

/// Persisted MCP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    pub transport: McpTransport,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// Live connection status and discovered tool count for an MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerStatus {
    pub name: String,
    pub enabled: bool,
    pub connected: bool,
    pub tools_count: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct McpServerRuntimeState {
    connected: bool,
    tools: Vec<ToolDefinition>,
    last_error: Option<String>,
}

/// Manages MCP server configurations, tool discovery (`tools/list`), and `tools/call` execution
/// across both Stdio subprocesses and Streamable HTTP endpoints.
#[derive(Debug, Clone, Default)]
pub struct McpClientManager {
    configs: Arc<RwLock<BTreeMap<String, McpServerConfig>>>,
    states: Arc<RwLock<BTreeMap<String, McpServerRuntimeState>>>,
}

impl McpClientManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn list_configs(&self) -> Vec<McpServerConfig> {
        self.configs
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn list_statuses(&self) -> Vec<McpServerStatus> {
        let cfgs = self.list_configs();
        let states = self.states.read().ok();
        cfgs.into_iter()
            .map(|c| {
                let st = states.as_ref().and_then(|m| m.get(&c.name));
                McpServerStatus {
                    name: c.name,
                    enabled: c.enabled,
                    connected: st.map(|s| s.connected).unwrap_or(false),
                    tools_count: st.map(|s| s.tools.len()).unwrap_or(0),
                    last_error: st.and_then(|s| s.last_error.clone()),
                }
            })
            .collect()
    }

    pub fn upsert_config(&self, cfg: McpServerConfig) {
        if let Ok(mut g) = self.configs.write() {
            g.insert(cfg.name.clone(), cfg);
        }
    }

    pub fn remove_config(&self, name: &str) -> bool {
        let removed = self
            .configs
            .write()
            .map(|mut g| g.remove(name).is_some())
            .unwrap_or(false);
        if let Ok(mut st) = self.states.write() {
            st.remove(name);
        }
        removed
    }

    /// Connects to a named MCP server, runs `initialize` + `tools/list`, and caches its discovered tools.
    pub async fn refresh_server(&self, name: &str) -> Result<McpServerStatus> {
        let cfg = self
            .configs
            .read()
            .ok()
            .and_then(|g| g.get(name).cloned())
            .ok_or_else(|| SymphonyError::NotFound(format!("MCP server '{name}' not configured")))?;

        if !cfg.enabled {
            if let Ok(mut st) = self.states.write() {
                st.insert(
                    cfg.name.clone(),
                    McpServerRuntimeState {
                        connected: false,
                        tools: Vec::new(),
                        last_error: None,
                    },
                );
            }
            return Ok(McpServerStatus {
                name: cfg.name,
                enabled: false,
                connected: false,
                tools_count: 0,
                last_error: None,
            });
        }

        let res = match &cfg.transport {
            McpTransport::Stdio { command, args, env } => {
                discover_stdio_tools(&cfg.name, command, args, env).await
            }
            McpTransport::Http { url, headers } => {
                discover_http_tools(&cfg.name, url, headers).await
            }
        };

        match res {
            Ok(tools) => {
                let count = tools.len();
                if let Ok(mut st) = self.states.write() {
                    st.insert(
                        cfg.name.clone(),
                        McpServerRuntimeState {
                            connected: true,
                            tools,
                            last_error: None,
                        },
                    );
                }
                Ok(McpServerStatus {
                    name: cfg.name,
                    enabled: true,
                    connected: true,
                    tools_count: count,
                    last_error: None,
                })
            }
            Err(e) => {
                let msg = e.to_string();
                if let Ok(mut st) = self.states.write() {
                    st.insert(
                        cfg.name.clone(),
                        McpServerRuntimeState {
                            connected: false,
                            tools: Vec::new(),
                            last_error: Some(msg.clone()),
                        },
                    );
                }
                Ok(McpServerStatus {
                    name: cfg.name,
                    enabled: true,
                    connected: false,
                    tools_count: 0,
                    last_error: Some(msg),
                })
            }
        }
    }

    pub fn discovered_tools(&self) -> Vec<ToolDefinition> {
        self.states
            .read()
            .map(|g| {
                g.values()
                    .filter(|s| s.connected)
                    .flat_map(|s| s.tools.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Registers all currently connected MCP tools into a `ToolRegistry`.
    pub fn sync_into_registry(&self, registry: &mut ToolRegistry) {
        for tool in self.discovered_tools() {
            registry.register(tool);
        }
    }

    /// Executes `tools/call` on a configured MCP server and extracts its text content.
    pub async fn call_tool(&self, server: &str, tool: &str, args: &Value) -> Result<String> {
        let cfg = self
            .configs
            .read()
            .ok()
            .and_then(|g| g.get(server).cloned())
            .ok_or_else(|| SymphonyError::NotFound(format!("MCP server '{server}' not configured")))?;

        if !cfg.enabled {
            return Err(SymphonyError::Validation(format!(
                "MCP server '{server}' is disabled"
            )));
        }

        match &cfg.transport {
            McpTransport::Stdio {
                command,
                args: cmd_args,
                env,
            } => call_stdio_tool(command, cmd_args, env, tool, args).await,
            McpTransport::Http { url, headers } => call_http_tool(url, headers, tool, args).await,
        }
    }
}

fn map_mcp_tools(server_name: &str, resp: &Value) -> Vec<ToolDefinition> {
    let Some(arr) = resp
        .pointer("/result/tools")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let raw_name = item.get("name").and_then(Value::as_str)?.trim();
            if raw_name.is_empty() {
                return None;
            }
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("External MCP tool")
                .to_string();
            let schema = item
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            Some(ToolDefinition {
                name: format!("mcp__{server_name}__{raw_name}"),
                description: format!("[MCP:{server_name}] {description}"),
                category: ToolCategory::Mcp,
                parameters_schema: schema,
                allowed_roles: vec![
                    AgentRole::Conductor,
                    AgentRole::Researcher,
                    AgentRole::Coder,
                    AgentRole::Verifier,
                ],
                read_only: false,
                requires_code_exec: false,
                mcp_server: Some(server_name.to_string()),
            })
        })
        .collect()
}

fn extract_mcp_tool_output(resp: &Value) -> Result<String> {
    if let Some(err) = resp.get("error") {
        return Err(SymphonyError::Exec(format!("MCP error: {err}")));
    }
    if let Some(content) = resp.pointer("/result/content").and_then(Value::as_array) {
        let mut parts = Vec::new();
        for item in content {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(text.to_string());
            } else {
                parts.push(item.to_string());
            }
        }
        return Ok(parts.join("\n"));
    }
    Ok(resp
        .get("result")
        .map(ToString::to_string)
        .unwrap_or_else(|| resp.to_string()))
}

async fn run_stdio_exchange(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    requests: &[Value],
) -> Result<Value> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| SymphonyError::Exec(format!("failed spawning MCP server '{command}': {e}")))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| SymphonyError::Exec("MCP server stdin unavailable".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| SymphonyError::Exec("MCP server stdout unavailable".into()))?;
    let mut lines = BufReader::new(stdout).lines();

    let mut last_response = Value::Null;
    for req in requests {
        let serialized = format!("{}\n", serde_json::to_string(req)?);
        stdin.write_all(serialized.as_bytes()).await?;
        stdin.flush().await?;

        // Notifications have no `id` and expect no response.
        if req.get("id").is_none() {
            continue;
        }
        let target_id = req.get("id").cloned().unwrap_or(Value::Null);
        let resp = tokio::time::timeout(Duration::from_secs(15), async {
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                    if val.get("id") == Some(&target_id) {
                        return Ok(val);
                    }
                }
            }
            Err(SymphonyError::Exec(
                "MCP stdio server closed stdout before responding".into(),
            ))
        })
        .await
        .map_err(|_| SymphonyError::Exec("MCP stdio request timed out".into()))??;
        last_response = resp;
    }

    let _ = child.kill().await;
    Ok(last_response)
}

async fn discover_stdio_tools(
    server_name: &str,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<Vec<ToolDefinition>> {
    let reqs = vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "symphony", "version": "0.1.0"}
            }
        }),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    ];
    let resp = run_stdio_exchange(command, args, env, &reqs).await?;
    Ok(map_mcp_tools(server_name, &resp))
}

async fn call_stdio_tool(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    tool: &str,
    tool_args: &Value,
) -> Result<String> {
    let reqs = vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "symphony", "version": "0.1.0"}
            }
        }),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": tool, "arguments": tool_args}
        }),
    ];
    let resp = run_stdio_exchange(command, args, env, &reqs).await?;
    extract_mcp_tool_output(&resp)
}

async fn post_http_jsonrpc(
    url: &str,
    headers: &BTreeMap<String, String>,
    payload: &Value,
) -> Result<Value> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    let mut req = client
        .post(url)
        .header("Accept", "application/json, text/event-stream")
        .json(payload);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }

    let resp = req
        .send()
        .await
        .map_err(|e| SymphonyError::Network(format!("MCP HTTP request failed: {e}")))?;

    if !resp.status().is_success() {
        return Err(SymphonyError::Network(format!(
            "MCP HTTP server returned {}",
            resp.status()
        )));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| SymphonyError::Network(e.to_string()))?;

    // Handle Streamable HTTP SSE (`data: {...}`) or plain JSON response.
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return Ok(v);
    }
    for line in text.lines() {
        if let Some(data) = line.trim().strip_prefix("data:") {
            if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                return Ok(v);
            }
        }
    }
    Err(SymphonyError::Network(
        "MCP HTTP server returned unparseable JSON-RPC response".into(),
    ))
}

async fn discover_http_tools(
    server_name: &str,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<ToolDefinition>> {
    let _ = post_http_jsonrpc(
        url,
        headers,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "symphony", "version": "0.1.0"}
            }
        }),
    )
    .await?;
    let resp = post_http_jsonrpc(
        url,
        headers,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    )
    .await?;
    Ok(map_mcp_tools(server_name, &resp))
}

async fn call_http_tool(
    url: &str,
    headers: &BTreeMap<String, String>,
    tool: &str,
    tool_args: &Value,
) -> Result<String> {
    let resp = post_http_jsonrpc(
        url,
        headers,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": tool, "arguments": tool_args}
        }),
    )
    .await?;
    extract_mcp_tool_output(&resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_mcp_client_discovers_and_calls_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("mock_mcp.py");
        std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    mid = msg.get("id")
    if mid is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}}}}
    elif method == "tools/list":
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"tools": [{"name": "echo_upper", "description": "Uppercase text", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}}
    elif method == "tools/call":
        text = msg.get("params", {}).get("arguments", {}).get("text", "")
        resp = {"jsonrpc": "2.0", "id": mid, "result": {"content": [{"type": "text", "text": text.upper()}]}}
    else:
        resp = {"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "not found"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();

        let mgr = McpClientManager::new();
        mgr.upsert_config(McpServerConfig {
            name: "demo".into(),
            transport: McpTransport::Stdio {
                command: "python3".into(),
                args: vec![script.display().to_string()],
                env: BTreeMap::new(),
            },
            enabled: true,
        });

        let status = mgr.refresh_server("demo").await.unwrap();
        assert!(status.connected, "error: {:?}", status.last_error);
        assert_eq!(status.tools_count, 1);

        let mut reg = ToolRegistry::with_builtins();
        mgr.sync_into_registry(&mut reg);
        assert!(reg.get("mcp__demo__echo_upper").is_some());

        let out = mgr
            .call_tool("demo", "echo_upper", &json!({"text": "symphony"}))
            .await
            .unwrap();
        assert_eq!(out, "SYMPHONY");
    }
}
