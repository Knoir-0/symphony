use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsError, JsResult, JsValue, NativeFunction, Source};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use symphony_core::permissions::{PermissionDecision, PermissionPolicy, PolicyPreset};

use crate::agent_tools::{validate_public_http_url, MAX_TOOL_OUTPUT_CHARS};
use crate::ingest::truncate_head_tail;
use crate::shell_policy::evaluate_shell_command;
use crate::tools::resolve_confined_relative_path;

const DEFAULT_TIMEOUT_SECS: u64 = 10;
const EXEC_LOOP_LIMIT: u64 = 500_000;
const EXEC_RECURSION_LIMIT: usize = 128;
const MAX_FS_READ_BYTES: usize = 1024 * 1024;
const MAX_FS_LIST_ENTRIES: usize = 500;
const MAX_FETCH_BODY_BYTES: usize = 512 * 1024;
const MAX_LOG_ENTRIES: usize = 100;
const IGNORED_LIST_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build"];

/// Effective runtime capabilities granted to a single custom JS tool invocation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JsToolCapabilities {
    pub allow_read: bool,
    pub allow_write: bool,
    pub allow_network: bool,
    pub allow_execute: bool,
    pub code_exec_authorized: bool,
}

/// Request payload for executing a single-file custom JavaScript tool in the Boa sandbox.
#[derive(Debug, Clone)]
pub struct JsToolRunRequest {
    pub tool_name: String,
    pub source: String,
    pub arguments: Value,
    pub workspace_root: Option<PathBuf>,
    pub capabilities: JsToolCapabilities,
    pub timeout: Duration,
}

impl JsToolRunRequest {
    pub fn new(
        tool_name: impl Into<String>,
        source: impl Into<String>,
        arguments: Value,
        workspace_root: Option<PathBuf>,
        capabilities: JsToolCapabilities,
    ) -> Self {
        Self {
            tool_name: tool_name.into(),
            source: source.into(),
            arguments,
            workspace_root,
            capabilities,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        }
    }
}

/// Structured output returned by a custom JS tool invocation (used by both the orchestrator and UI Test Runner).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsToolExecutionResult {
    pub success: bool,
    pub output: Value,
    pub output_text: String,
    pub logs: Vec<String>,
    pub error: Option<String>,
    pub duration_ms: u64,
}

fn strip_top_level_exports(source: &str) -> String {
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

fn list_confined_files(workspace_root: &Path, rel_dir: &str) -> Result<Vec<String>, String> {
    let base = if rel_dir.trim().is_empty() || rel_dir.trim() == "." {
        workspace_root
            .canonicalize()
            .map_err(|e| format!("failed to canonicalize workspace root: {e}"))?
    } else {
        resolve_confined_relative_path(workspace_root, rel_dir)
            .map_err(|e| format!("invalid path '{rel_dir}': {e}"))?
    };

    let canon_root = workspace_root
        .canonicalize()
        .map_err(|e| format!("failed to canonicalize workspace root: {e}"))?;

    if !base.exists() {
        return Err(format!("directory '{rel_dir}' does not exist"));
    }

    let mut out = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back(base);

    while let Some(dir) = queue.pop_front() {
        if out.len() >= MAX_FS_LIST_ENTRIES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        children.sort();
        for child in children {
            if out.len() >= MAX_FS_LIST_ENTRIES {
                break;
            }
            let Ok(meta) = std::fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let Ok(resolved) = child.canonicalize() else {
                    continue;
                };
                if !resolved.starts_with(&canon_root) || resolved.is_dir() {
                    continue;
                }
                if resolved.is_file() {
                    if let Ok(rel) = child.strip_prefix(&canon_root) {
                        out.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
                continue;
            }
            let name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if meta.is_dir() {
                if !IGNORED_LIST_DIRS.contains(&name) {
                    queue.push_back(child);
                }
            } else if meta.is_file() {
                if let Ok(rel) = child.strip_prefix(&canon_root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    Ok(out)
}

#[derive(Clone)]
struct HostState {
    handle: tokio::runtime::Handle,
    workspace_root: Option<PathBuf>,
    caps: JsToolCapabilities,
    logs: Arc<Mutex<Vec<String>>>,
}

fn build_ctx_object(ctx: &mut Context, host: HostState) -> JsResult<JsValue> {
    // ctx.log(...args)
    let log_host = host.clone();
    // SAFETY: NativeFunction::from_closure captures Rust state without GC-managed Boa handles.
    let log_fn = unsafe {
        NativeFunction::from_closure(move |_this, args, js_ctx| {
            let mut parts = Vec::with_capacity(args.len());
            for arg in args {
                let s = arg.to_string(js_ctx)?.to_std_string_escaped();
                parts.push(s);
            }
            if let Ok(mut logs) = log_host.logs.lock() {
                if logs.len() < MAX_LOG_ENTRIES {
                    logs.push(parts.join(" "));
                }
            }
            Ok(JsValue::undefined())
        })
    };

    // ctx.fs.read(path)
    let fs_read_host = host.clone();
    let fs_read_fn = unsafe {
        NativeFunction::from_closure(move |_this, args, js_ctx| {
            if !fs_read_host.caps.allow_read {
                return Err(JsError::from_opaque(
                    js_string!("permission denied: ctx.fs.read requires 'read' permission").into(),
                ));
            }
            let Some(root) = &fs_read_host.workspace_root else {
                return Err(JsError::from_opaque(
                    js_string!("ctx.fs.read requires an active workspace").into(),
                ));
            };
            let rel = args
                .first()
                .ok_or_else(|| {
                    JsError::from_opaque(js_string!("ctx.fs.read(path) requires a path").into())
                })?
                .to_string(js_ctx)?
                .to_std_string_escaped();
            let resolved = resolve_confined_relative_path(root, &rel).map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.fs.read failed: {e}")).into())
            })?;
            let bytes = std::fs::read(&resolved).map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.fs.read failed: {e}")).into())
            })?;
            if bytes.len() > MAX_FS_READ_BYTES {
                return Err(JsError::from_opaque(
                    js_string!(format!(
                        "ctx.fs.read failed: file exceeds {} KB limit",
                        MAX_FS_READ_BYTES / 1024
                    ))
                    .into(),
                ));
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            Ok(JsValue::from(js_string!(text)))
        })
    };

    // ctx.fs.write(path, content)
    let fs_write_host = host.clone();
    let fs_write_fn = unsafe {
        NativeFunction::from_closure(move |_this, args, js_ctx| {
            if !fs_write_host.caps.allow_write {
                return Err(JsError::from_opaque(
                    js_string!("permission denied: ctx.fs.write requires 'write' permission")
                        .into(),
                ));
            }
            let Some(root) = &fs_write_host.workspace_root else {
                return Err(JsError::from_opaque(
                    js_string!("ctx.fs.write requires an active workspace").into(),
                ));
            };
            let rel = args
                .first()
                .ok_or_else(|| {
                    JsError::from_opaque(
                        js_string!("ctx.fs.write(path, content) requires a path").into(),
                    )
                })?
                .to_string(js_ctx)?
                .to_std_string_escaped();
            let content = args
                .get(1)
                .ok_or_else(|| {
                    JsError::from_opaque(
                        js_string!("ctx.fs.write(path, content) requires content").into(),
                    )
                })?
                .to_string(js_ctx)?
                .to_std_string_escaped();
            let resolved = resolve_confined_relative_path(root, &rel).map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.fs.write failed: {e}")).into())
            })?;
            if let Some(parent) = resolved.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    JsError::from_opaque(js_string!(format!("ctx.fs.write failed: {e}")).into())
                })?;
            }
            std::fs::write(&resolved, content.as_bytes()).map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.fs.write failed: {e}")).into())
            })?;
            Ok(JsValue::from(true))
        })
    };

    // ctx.fs.list(dir?)
    let fs_list_host = host.clone();
    let fs_list_fn = unsafe {
        NativeFunction::from_closure(move |_this, args, js_ctx| {
            if !fs_list_host.caps.allow_read {
                return Err(JsError::from_opaque(
                    js_string!("permission denied: ctx.fs.list requires 'read' permission").into(),
                ));
            }
            let Some(root) = &fs_list_host.workspace_root else {
                return Err(JsError::from_opaque(
                    js_string!("ctx.fs.list requires an active workspace").into(),
                ));
            };
            let rel = match args.first() {
                Some(v) if !v.is_undefined() && !v.is_null() => {
                    v.to_string(js_ctx)?.to_std_string_escaped()
                }
                _ => String::new(),
            };
            let files = list_confined_files(root, &rel).map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.fs.list failed: {e}")).into())
            })?;
            JsValue::from_json(&json!(files), js_ctx)
        })
    };

    // ctx.fetch(url, opts?)
    let fetch_host = host.clone();
    let fetch_fn = unsafe {
        NativeFunction::from_closure(move |_this, args, js_ctx| {
            if !fetch_host.caps.allow_network {
                return Err(JsError::from_opaque(
                    js_string!("permission denied: ctx.fetch requires 'network' permission").into(),
                ));
            }
            let url = args
                .first()
                .ok_or_else(|| {
                    JsError::from_opaque(js_string!("ctx.fetch(url, opts?) requires a url").into())
                })?
                .to_string(js_ctx)?
                .to_std_string_escaped();

            let opts_json = match args.get(1) {
                Some(v) if !v.is_undefined() && !v.is_null() => v.to_json(js_ctx)?,
                _ => json!({}),
            };
            let method = opts_json
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("GET")
                .to_ascii_uppercase();
            let body = opts_json
                .get("body")
                .and_then(Value::as_str)
                .map(str::to_string);
            let headers: Vec<(String, String)> = opts_json
                .get("headers")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default();

            let fetch_result: Result<Value, String> = fetch_host.handle.block_on(async move {
                let parsed = validate_public_http_url(&url)
                    .await
                    .map_err(|e| format!("URL blocked: {e}"))?;
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(8))
                    .redirect(reqwest::redirect::Policy::none())
                    .user_agent("SymphonyCustomTool/0.1")
                    .build()
                    .map_err(|e| format!("HTTP client error: {e}"))?;
                let req_method = reqwest::Method::from_bytes(method.as_bytes())
                    .map_err(|e| format!("invalid HTTP method '{method}': {e}"))?;
                let mut req = client.request(req_method, parsed);
                for (k, v) in headers {
                    req = req.header(&k, &v);
                }
                if let Some(b) = body {
                    req = req.body(b);
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| format!("HTTP request failed: {e}"))?;
                let status = resp.status().as_u16();
                let ok = resp.status().is_success();
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| format!("failed reading HTTP body: {e}"))?;
                let slice = if bytes.len() > MAX_FETCH_BODY_BYTES {
                    &bytes[..MAX_FETCH_BODY_BYTES]
                } else {
                    &bytes[..]
                };
                let text = String::from_utf8_lossy(slice).into_owned();
                Ok(json!({ "status": status, "ok": ok, "body": text }))
            });

            let res_val = fetch_result.map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.fetch failed: {e}")).into())
            })?;
            JsValue::from_json(&res_val, js_ctx)
        })
    };

    // ctx.shell(command)
    let shell_host = host.clone();
    let shell_fn = unsafe {
        NativeFunction::from_closure(move |_this, args, js_ctx| {
            if !shell_host.caps.allow_execute {
                return Err(JsError::from_opaque(
                    js_string!("permission denied: ctx.shell requires 'execute' permission").into(),
                ));
            }
            if !shell_host.caps.code_exec_authorized {
                return Err(JsError::from_opaque(
                    js_string!(
                        "permission denied: ctx.shell requires opt-in code_exec authorization"
                    )
                    .into(),
                ));
            }
            let Some(root) = shell_host.workspace_root.clone() else {
                return Err(JsError::from_opaque(
                    js_string!("ctx.shell requires an active workspace").into(),
                ));
            };
            let command = args
                .first()
                .ok_or_else(|| {
                    JsError::from_opaque(
                        js_string!("ctx.shell(command) requires a command string").into(),
                    )
                })?
                .to_string(js_ctx)?
                .to_std_string_escaped();

            let eval = evaluate_shell_command(
                &PermissionPolicy::from_preset(PolicyPreset::Agent),
                &command,
            );
            if matches!(eval.decision, PermissionDecision::Deny) {
                return Err(JsError::from_opaque(
                    js_string!(format!("ctx.shell blocked: {}", eval.reason)).into(),
                ));
            }

            let shell_result: Result<Value, String> = shell_host.handle.block_on(async move {
                let mut cmd = tokio::process::Command::new("sh");
                cmd.arg("-c")
                    .arg(&command)
                    .current_dir(&root)
                    .kill_on_drop(true);
                if let Some(parent) = root.parent() {
                    cmd.env("GIT_CEILING_DIRECTORIES", parent);
                }
                let out = tokio::time::timeout(Duration::from_secs(8), cmd.output())
                    .await
                    .map_err(|_| "shell command timed out".to_string())?
                    .map_err(|e| format!("failed spawning shell command: {e}"))?;
                let exit_code = out.status.code().unwrap_or(-1);
                let stdout = truncate_head_tail(
                    &String::from_utf8_lossy(&out.stdout),
                    MAX_TOOL_OUTPUT_CHARS / 2,
                    50,
                );
                let stderr = truncate_head_tail(
                    &String::from_utf8_lossy(&out.stderr),
                    MAX_TOOL_OUTPUT_CHARS / 4,
                    50,
                );
                Ok(json!({
                    "exitCode": exit_code,
                    "stdout": stdout,
                    "stderr": stderr,
                }))
            });

            let res_val = shell_result.map_err(|e| {
                JsError::from_opaque(js_string!(format!("ctx.shell failed: {e}")).into())
            })?;
            JsValue::from_json(&res_val, js_ctx)
        })
    };

    let fs_obj = ObjectInitializer::new(ctx)
        .function(fs_read_fn, js_string!("read"), 1)
        .function(fs_write_fn, js_string!("write"), 2)
        .function(fs_list_fn, js_string!("list"), 1)
        .build();

    let ctx_obj = ObjectInitializer::new(ctx)
        .function(log_fn, js_string!("log"), 1)
        .function(fetch_fn, js_string!("fetch"), 2)
        .function(shell_fn, js_string!("shell"), 1)
        .property(js_string!("fs"), fs_obj, Attribute::READONLY)
        .build();

    Ok(ctx_obj.into())
}

/// Executes a custom single-file JavaScript tool inside a fresh sandboxed Boa engine context
/// on a blocking worker thread with strict timeout, loop, and recursion limits.
pub async fn execute_custom_js_tool(req: JsToolRunRequest) -> JsToolExecutionResult {
    let started = Instant::now();
    let handle = tokio::runtime::Handle::current();
    let timeout = req.timeout;
    let logs = Arc::new(Mutex::new(Vec::new()));
    let logs_ref = logs.clone();

    let join = tokio::task::spawn_blocking(move || {
        let mut js_ctx = Context::default();
        js_ctx
            .runtime_limits_mut()
            .set_loop_iteration_limit(EXEC_LOOP_LIMIT);
        js_ctx
            .runtime_limits_mut()
            .set_recursion_limit(EXEC_RECURSION_LIMIT);

        let host_state = HostState {
            handle,
            workspace_root: req.workspace_root,
            caps: req.capabilities,
            logs: logs_ref,
        };

        let ctx_val = match build_ctx_object(&mut js_ctx, host_state) {
            Ok(v) => v,
            Err(e) => return Err(format!("failed building host ctx: {e}")),
        };
        let args_val = match JsValue::from_json(&req.arguments, &mut js_ctx) {
            Ok(v) => v,
            Err(e) => return Err(format!("failed converting arguments to JS: {e}")),
        };

        js_ctx
            .register_global_property(js_string!("__symphony_args"), args_val, Attribute::READONLY)
            .map_err(|e| format!("failed registering args: {e}"))?;
        js_ctx
            .register_global_property(js_string!("__symphony_ctx"), ctx_val, Attribute::READONLY)
            .map_err(|e| format!("failed registering ctx: {e}"))?;

        let stripped = strip_top_level_exports(&req.source);
        let wrapper = format!(
            "(function() {{\n{stripped}\nif (typeof run !== 'function') {{ throw new Error('missing run(args, ctx) function'); }}\nreturn run(__symphony_args, __symphony_ctx);\n}})();"
        );

        let ret = js_ctx
            .eval(Source::from_bytes(wrapper.as_bytes()))
            .map_err(|e| format!("JS runtime error: {e}"))?;

        if ret.is_undefined() {
            Ok(Value::Null)
        } else {
            ret.to_json(&mut js_ctx)
                .map_err(|e| format!("failed serializing JS return value to JSON: {e}"))
        }
    });

    let duration_ms = |start: Instant| start.elapsed().as_millis() as u64;
    let captured_logs = || logs.lock().map(|g| g.clone()).unwrap_or_default();

    match tokio::time::timeout(timeout, join).await {
        Ok(Ok(Ok(val))) => {
            let raw_text = match &val {
                Value::String(s) => s.clone(),
                other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
            };
            let output_text = truncate_head_tail(&raw_text, MAX_TOOL_OUTPUT_CHARS, 50);
            JsToolExecutionResult {
                success: true,
                output: val,
                output_text,
                logs: captured_logs(),
                error: None,
                duration_ms: duration_ms(started),
            }
        }
        Ok(Ok(Err(err))) => JsToolExecutionResult {
            success: false,
            output: Value::Null,
            output_text: String::new(),
            logs: captured_logs(),
            error: Some(err),
            duration_ms: duration_ms(started),
        },
        Ok(Err(join_err)) => JsToolExecutionResult {
            success: false,
            output: Value::Null,
            output_text: String::new(),
            logs: captured_logs(),
            error: Some(format!("custom JS worker panicked: {join_err}")),
            duration_ms: duration_ms(started),
        },
        Err(_) => JsToolExecutionResult {
            success: false,
            output: Value::Null,
            output_text: String::new(),
            logs: captured_logs(),
            error: Some(format!(
                "custom JS tool '{}' timed out after {}s",
                req.tool_name,
                timeout.as_secs()
            )),
            duration_ms: duration_ms(started),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_pure_compute_tool_and_captures_logs() {
        let src = r#"
export const tool = { name: "add_nums", description: "Add two numbers" };
export function run(args, ctx) {
  ctx.log("adding", args.a, args.b);
  return { sum: args.a + args.b };
}
"#;
        let res = execute_custom_js_tool(JsToolRunRequest::new(
            "add_nums",
            src,
            json!({ "a": 19, "b": 23 }),
            None,
            JsToolCapabilities::default(),
        ))
        .await;
        assert!(res.success, "err: {:?}", res.error);
        assert_eq!(res.output, json!({ "sum": 42 }));
        assert_eq!(res.logs, vec!["adding 19 23"]);
    }

    #[tokio::test]
    async fn enforces_fs_permissions_and_workspace_confinement() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("hello.txt"), "symphony").unwrap();

        let src = r#"
export const tool = { name: "read_it", description: "Read file" };
export function run(args, ctx) {
  return { text: ctx.fs.read(args.path), files: ctx.fs.list(".") };
}
"#;
        // Without read permission -> fails
        let denied = execute_custom_js_tool(JsToolRunRequest::new(
            "read_it",
            src,
            json!({ "path": "hello.txt" }),
            Some(tmp.path().to_path_buf()),
            JsToolCapabilities::default(),
        ))
        .await;
        assert!(!denied.success);

        // With read permission -> succeeds
        let ok = execute_custom_js_tool(JsToolRunRequest::new(
            "read_it",
            src,
            json!({ "path": "hello.txt" }),
            Some(tmp.path().to_path_buf()),
            JsToolCapabilities {
                allow_read: true,
                ..Default::default()
            },
        ))
        .await;
        assert!(ok.success, "err: {:?}", ok.error);
        assert_eq!(ok.output["text"], json!("symphony"));
        assert_eq!(ok.output["files"], json!(["hello.txt"]));

        // Path traversal -> fails
        let escape = execute_custom_js_tool(JsToolRunRequest::new(
            "read_it",
            src,
            json!({ "path": "../outside.txt" }),
            Some(tmp.path().to_path_buf()),
            JsToolCapabilities {
                allow_read: true,
                ..Default::default()
            },
        ))
        .await;
        assert!(!escape.success);
    }

    #[tokio::test]
    async fn blocks_infinite_loops_via_boa_iteration_limit() {
        let src = r#"
export const tool = { name: "spin", description: "Infinite loop" };
export function run() {
  while (true) {}
}
"#;
        let res = execute_custom_js_tool(JsToolRunRequest::new(
            "spin",
            src,
            json!({}),
            None,
            JsToolCapabilities::default(),
        ))
        .await;
        assert!(!res.success);
        assert!(res.error.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn list_confined_files_skips_symlinks_escaping_workspace() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "top-secret").unwrap();

        let ws = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("inside.txt"), "ok").unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.path().join("escape_dir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            ws.path().join("escape_file.txt"),
        )
        .unwrap();

        let listed = list_confined_files(ws.path(), ".").unwrap();
        assert_eq!(listed, vec!["inside.txt".to_string()]);
    }
}
