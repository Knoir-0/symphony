//! Minimally scoped direct-`argv` command execution for explicitly authorized desktop
//! `code_exec` hosts. Never invokes a shell; enforces shared hard-safety checks, confined
//! `cwd` and workspace-relative script paths, sanitized environment variables, Unix
//! process-group cleanup for `<500ms` preemption, and bounded output streaming.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::process::Stdio;
#[cfg(not(target_os = "android"))]
use std::time::Duration;
use std::time::Instant;

use symphony_core::domain::CapabilityManifest;
#[cfg(not(target_os = "android"))]
use symphony_core::domain::NodeCapability;
#[cfg(not(target_os = "android"))]
use symphony_core::permissions::hard_denied_command;
use symphony_core::{Result, SymphonyError};
#[cfg(not(target_os = "android"))]
use tokio::io::{AsyncRead, AsyncReadExt};
#[cfg(not(target_os = "android"))]
use tokio::process::Command;

use crate::agent_tools::{ToolExecutionOutput, MAX_TOOL_OUTPUT_CHARS};
#[cfg(not(target_os = "android"))]
use crate::authorize_workspace_access;
use crate::ingest::truncate_head_tail;
#[cfg(not(target_os = "android"))]
use crate::saf::is_saf_tree_uri;
#[cfg(not(target_os = "android"))]
use crate::tools::resolve_confined_relative_path;

pub const DEFAULT_COMMAND_TIMEOUT_SECS: u64 = 60;
pub const MAX_COMMAND_TIMEOUT_SECS: u64 = 300;
pub const MAX_COMMAND_STREAM_BYTES: usize = 512 * 1024;
#[cfg(not(target_os = "android"))]
const TIMEOUT_GRACE_MS: u64 = 150;
#[cfg(not(target_os = "android"))]
const PIPE_DRAIN_AFTER_EXIT_MS: u64 = 500;

const SAFE_ENV_EXACT: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "TMPDIR",
    "TMP",
    "TEMP",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOPATH",
    "GOMODCACHE",
    "GOCACHE",
    "JAVA_HOME",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "PYENV_ROOT",
    "NVM_DIR",
    "FNM_DIR",
    "VOLTA_HOME",
    "MISE_DATA_DIR",
    "MISE_CONFIG_DIR",
    "MISE_CACHE_DIR",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "PKG_CONFIG_PATH",
    "SDKROOT",
    "DEVELOPER_DIR",
];

/// Request parameters for executing a single direct-`argv` command inside a workspace.
#[derive(Debug, Clone)]
pub struct CommandRunRequest {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub timeout_secs: Option<u64>,
}

/// Structured result of executing a confined direct-`argv` command.
#[derive(Debug, Clone)]
pub struct CommandRunOutput {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated_bytes: usize,
    pub stderr_truncated_bytes: usize,
    pub duration_ms: u64,
}

impl CommandRunOutput {
    pub fn succeeded(&self) -> bool {
        !self.timed_out && self.exit_code == Some(0)
    }

    pub fn format_for_tool(&self, timeout_secs: u64) -> String {
        let mut out = String::new();
        if self.timed_out {
            out.push_str(&format!("Command timed out after {timeout_secs}s.\n"));
        } else if let Some(code) = self.exit_code {
            out.push_str(&format!("exit_code: {code}\n"));
        } else {
            out.push_str("exit_code: terminated by signal\n");
        }

        let has_stdout = !self.stdout.is_empty();
        let has_stderr = !self.stderr.is_empty();

        if has_stdout {
            out.push_str(&self.stdout);
            if !self.stdout.ends_with('\n') {
                out.push('\n');
            }
            if self.stdout_truncated_bytes > 0 {
                out.push_str(&format!(
                    "...[stdout capped: dropped {} bytes]...\n",
                    self.stdout_truncated_bytes
                ));
            }
        }
        if has_stderr {
            if has_stdout {
                out.push_str("\n[stderr]\n");
            } else {
                out.push_str("[stderr]\n");
            }
            out.push_str(&self.stderr);
            if !self.stderr.ends_with('\n') {
                out.push('\n');
            }
            if self.stderr_truncated_bytes > 0 {
                out.push_str(&format!(
                    "...[stderr capped: dropped {} bytes]...\n",
                    self.stderr_truncated_bytes
                ));
            }
        }
        if !has_stdout && !has_stderr && !self.timed_out {
            out.push_str("(no output)");
        }

        truncate_head_tail(out.trim_end(), MAX_TOOL_OUTPUT_CHARS, 20)
    }
}

/// RAII guard that kills the entire Unix process group if the command task is dropped/aborted
/// (e.g. during `<500ms` idle preemption or user stop).
#[cfg(not(target_os = "android"))]
struct ProcessGroupGuard {
    #[cfg(unix)]
    pgid: Option<libc::pid_t>,
    #[cfg(not(unix))]
    _unused: (),
}

#[cfg(not(target_os = "android"))]
impl ProcessGroupGuard {
    fn new(child_pid: Option<u32>) -> Self {
        #[cfg(unix)]
        {
            Self {
                pgid: child_pid.and_then(|p| libc::pid_t::try_from(p).ok()),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child_pid;
            Self { _unused: () }
        }
    }

    fn disarm(&mut self) {
        #[cfg(unix)]
        {
            self.pgid = None;
        }
    }

    #[cfg(unix)]
    fn signal_group(&self, sig: libc::c_int) {
        if let Some(pgid) = self.pgid {
            if pgid > 0 {
                // SAFETY: `pgid` is a valid positive PID of a child spawned with `process_group(0)`.
                unsafe {
                    libc::kill(-pgid, sig);
                }
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            self.signal_group(libc::SIGKILL);
        }
    }
}

/// Builds a sanitized child environment containing only curated toolchain/locale variables
/// and a `PATH` stripped of empty/`. ` entries so bare names never execute from cwd.
pub fn build_sanitized_env() -> Vec<(OsString, OsString)> {
    let mut env = Vec::new();
    for (k, v) in std::env::vars_os() {
        let Some(k_str) = k.to_str() else {
            continue;
        };
        if k_str == "PATH" {
            let filtered: Vec<PathBuf> = std::env::split_paths(&v)
                .filter(|p| {
                    let s = p.as_os_str();
                    !s.is_empty() && s != "." && s != "./"
                })
                .collect();
            if let Ok(joined) = std::env::join_paths(filtered) {
                env.push((k, joined));
            }
            continue;
        }
        if SAFE_ENV_EXACT.contains(&k_str) || k_str.starts_with("LC_") {
            env.push((k, v));
        }
    }
    env.push((OsString::from("CI"), OsString::from("1")));
    env.push((OsString::from("NO_COLOR"), OsString::from("1")));
    env.push((OsString::from("TERM"), OsString::from("dumb")));
    env
}

#[cfg(not(target_os = "android"))]
fn resolve_command_program(canon_wt: &Path, raw_program: &str) -> Result<OsString> {
    let trimmed = raw_program.trim();
    if !trimmed.contains('/') {
        return Ok(OsString::from(trimmed));
    }
    let resolved = resolve_confined_relative_path(canon_wt, trimmed)?;
    if !resolved.exists() {
        return Err(SymphonyError::NotFound(format!(
            "workspace command `{trimmed}` does not exist"
        )));
    }
    let canon_prog = resolved.canonicalize()?;
    if !canon_prog.starts_with(canon_wt) {
        return Err(SymphonyError::Validation(format!(
            "workspace command `{trimmed}` escapes workspace confinement via symlink"
        )));
    }
    if !canon_prog.is_file() {
        return Err(SymphonyError::Validation(format!(
            "workspace command `{trimmed}` is not a regular file"
        )));
    }
    Ok(canon_prog.into_os_string())
}

#[cfg(not(target_os = "android"))]
fn resolve_command_cwd(canon_wt: &Path, raw_cwd: Option<&str>) -> Result<PathBuf> {
    let trimmed = raw_cwd.map(str::trim).unwrap_or("");
    if trimmed.is_empty() || trimmed == "." {
        return Ok(canon_wt.to_path_buf());
    }
    let resolved = resolve_confined_relative_path(canon_wt, trimmed)?;
    if !resolved.exists() {
        return Err(SymphonyError::NotFound(format!(
            "working directory `{trimmed}` does not exist"
        )));
    }
    let canon_cwd = resolved.canonicalize()?;
    if !canon_cwd.starts_with(canon_wt) {
        return Err(SymphonyError::Validation(format!(
            "working directory `{trimmed}` escapes workspace confinement via symlink"
        )));
    }
    if !canon_cwd.is_dir() {
        return Err(SymphonyError::Validation(format!(
            "working directory `{trimmed}` is not a directory"
        )));
    }
    Ok(canon_cwd)
}

#[cfg(not(target_os = "android"))]
async fn read_bounded<R: AsyncRead + Unpin>(mut reader: R, max_bytes: usize) -> (String, usize) {
    let mut kept = Vec::new();
    let mut dropped = 0usize;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                if kept.len() < max_bytes {
                    let take = (max_bytes - kept.len()).min(n);
                    kept.extend_from_slice(&buf[..take]);
                    dropped = dropped.saturating_add(n - take);
                } else {
                    dropped = dropped.saturating_add(n);
                }
            }
            Err(_) => break,
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), dropped)
}

/// Executes a single direct-`argv` command confined to `worktree_root` on an authorized desktop
/// `code_exec` host.
pub async fn run_confined_command(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    worktree_root: &Path,
    req: &CommandRunRequest,
) -> Result<CommandRunOutput> {
    #[cfg(target_os = "android")]
    {
        let _ = (host_manifest, workspace_root, worktree_root, req);
        return Err(SymphonyError::Validation(
            "direct command execution is not supported on Android hosts".into(),
        ));
    }

    #[cfg(not(target_os = "android"))]
    {
        let started = Instant::now();
        if workspace_root.to_str().is_some_and(is_saf_tree_uri) {
            return Err(SymphonyError::Validation(
                "direct command execution is not available for Android SAF workspaces".into(),
            ));
        }
        if !host_manifest.has_capability(NodeCapability::CodeExec) {
            return Err(SymphonyError::Validation(format!(
                "node {} does not have opt-in code_exec authorization",
                host_manifest.node_id
            )));
        }

        let canon_wt = authorize_workspace_access(host_manifest, workspace_root, worktree_root)?;

        if let Some(reason) = hard_denied_command(&req.argv) {
            return Err(SymphonyError::Validation(reason));
        }

        let program = resolve_command_program(&canon_wt, &req.argv[0])?;
        let cwd = resolve_command_cwd(&canon_wt, req.cwd.as_deref())?;
        let timeout_secs = req
            .timeout_secs
            .unwrap_or(DEFAULT_COMMAND_TIMEOUT_SECS)
            .clamp(1, MAX_COMMAND_TIMEOUT_SECS);
        let timeout = Duration::from_secs(timeout_secs);

        let mut cmd = Command::new(&program);
        cmd.args(&req.argv[1..])
            .current_dir(&cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear()
            .envs(build_sanitized_env())
            .kill_on_drop(true);

        #[cfg(unix)]
        {
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SymphonyError::NotFound(format!(
                    "command `{}` not found on PATH or in workspace",
                    req.argv[0].trim()
                ))
            } else if e.kind() == std::io::ErrorKind::PermissionDenied {
                SymphonyError::Validation(format!(
                    "command `{}` is not executable (permission denied)",
                    req.argv[0].trim()
                ))
            } else {
                SymphonyError::Exec(format!("failed spawning `{}`: {e}", req.argv[0].trim()))
            }
        })?;

        let mut pg_guard = ProcessGroupGuard::new(child.id());

        let stdout_task = child
            .stdout
            .take()
            .map(|r| tokio::spawn(read_bounded(r, MAX_COMMAND_STREAM_BYTES)));
        let stderr_task = child
            .stderr
            .take()
            .map(|r| tokio::spawn(read_bounded(r, MAX_COMMAND_STREAM_BYTES)));

        let (exit_code, timed_out) = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(Ok(status)) => {
                pg_guard.disarm();
                (status.code(), false)
            }
            Ok(Err(e)) => {
                drop(pg_guard);
                return Err(SymphonyError::Exec(format!(
                    "failed waiting for `{}`: {e}",
                    req.argv[0].trim()
                )));
            }
            Err(_) => {
                #[cfg(unix)]
                {
                    pg_guard.signal_group(libc::SIGTERM);
                    match tokio::time::timeout(
                        Duration::from_millis(TIMEOUT_GRACE_MS),
                        child.wait(),
                    )
                    .await
                    {
                        Ok(_) => {
                            pg_guard.disarm();
                        }
                        Err(_) => {
                            pg_guard.signal_group(libc::SIGKILL);
                            let _ = tokio::time::timeout(
                                Duration::from_millis(TIMEOUT_GRACE_MS),
                                child.wait(),
                            )
                            .await;
                            pg_guard.disarm();
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    pg_guard.disarm();
                }
                (None, true)
            }
        };

        let drain_limit = Duration::from_millis(PIPE_DRAIN_AFTER_EXIT_MS);
        let (stdout, stdout_truncated_bytes) = match stdout_task {
            Some(handle) => tokio::time::timeout(drain_limit, handle)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default(),
            None => (String::new(), 0),
        };
        let (stderr, stderr_truncated_bytes) = match stderr_task {
            Some(handle) => tokio::time::timeout(drain_limit, handle)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default(),
            None => (String::new(), 0),
        };

        Ok(CommandRunOutput {
            exit_code,
            timed_out,
            stdout,
            stderr,
            stdout_truncated_bytes,
            stderr_truncated_bytes,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }
}

/// Parses `run_command` tool arguments and executes the command, returning a [`ToolExecutionOutput`].
pub(crate) async fn execute_run_command_tool(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    worktree_root: &Path,
    args: &serde_json::Value,
) -> ToolExecutionOutput {
    let started = Instant::now();
    let Some(argv_val) = args.get("argv").and_then(serde_json::Value::as_array) else {
        return ToolExecutionOutput::err(
            "run_command",
            "missing required string array parameter 'argv' (e.g. [\"cargo\", \"test\"])",
            0,
        );
    };
    let mut argv = Vec::with_capacity(argv_val.len());
    for item in argv_val {
        let Some(s) = item.as_str() else {
            return ToolExecutionOutput::err(
                "run_command",
                "every entry in 'argv' must be a string",
                0,
            );
        };
        argv.push(s.to_string());
    }
    let cwd = args
        .get("cwd")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(serde_json::Value::as_u64)
        .map(|s| s.clamp(1, MAX_COMMAND_TIMEOUT_SECS));

    let effective_timeout = timeout_secs.unwrap_or(DEFAULT_COMMAND_TIMEOUT_SECS);
    let req = CommandRunRequest {
        argv,
        cwd,
        timeout_secs,
    };

    match run_confined_command(host_manifest, workspace_root, worktree_root, &req).await {
        Ok(res) => {
            let formatted = res.format_for_tool(effective_timeout);
            if res.succeeded() {
                ToolExecutionOutput::ok("run_command", formatted, res.duration_ms)
            } else {
                ToolExecutionOutput::err("run_command", formatted, res.duration_ms)
            }
        }
        Err(e) => ToolExecutionOutput::err(
            "run_command",
            e.to_string(),
            started.elapsed().as_millis() as u64,
        ),
    }
}

#[cfg(all(test, unix, not(target_os = "android")))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use symphony_core::domain::{
        ComputeTelemetry, CpuArch, NodeId, NodeLifecycleState, OsFamily, PowerTelemetry,
        ThermalStatus,
    };

    use super::*;

    fn test_manifest(with_code_exec: bool) -> CapabilityManifest {
        let mut caps = vec![NodeCapability::Inference];
        if with_code_exec {
            caps.push(NodeCapability::CodeExec);
        }
        CapabilityManifest {
            node_id: NodeId::new("node_cmd_test").unwrap(),
            display_name: "Cmd Test".into(),
            os: OsFamily::Macos,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::IdleEligible,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 100,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: true,
                loaded_model: None,
                param_billions: 8,
                context_length: 16_384,
                bench_tok_per_sec: 40.0,
                free_mem_mb: 8_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: caps,
        }
    }

    #[tokio::test]
    async fn executes_bare_path_binary_and_preserves_literal_argv() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = test_manifest(true);
        let req = CommandRunRequest {
            argv: vec![
                "printf".into(),
                "%s|%s".into(),
                "a;b".into(),
                "$HOME".into(),
            ],
            cwd: None,
            timeout_secs: Some(10),
        };
        let out = run_confined_command(&manifest, tmp.path(), tmp.path(), &req)
            .await
            .unwrap();
        assert!(out.succeeded());
        // Direct argv: shell metacharacters and $HOME must remain literal.
        assert_eq!(out.stdout, "a;b|$HOME");
    }

    #[tokio::test]
    async fn executes_workspace_relative_script_and_confined_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let scripts = tmp.path().join("scripts");
        let sub = tmp.path().join("subdir");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        let script = scripts.join("hello.sh");
        std::fs::write(&script, "#!/bin/sh\necho \"arg=$1\"\npwd\n").unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let manifest = test_manifest(true);
        let req = CommandRunRequest {
            argv: vec!["./scripts/hello.sh".into(), "world".into()],
            cwd: Some("subdir".into()),
            timeout_secs: Some(10),
        };
        let out = run_confined_command(&manifest, tmp.path(), tmp.path(), &req)
            .await
            .unwrap();
        assert!(out.succeeded(), "stderr={}", out.stderr);
        assert!(out.stdout.contains("arg=world"));
        assert!(out.stdout.contains("subdir"));
    }

    #[tokio::test]
    async fn blocks_shells_git_outside_symlinks_and_missing_code_exec() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let outside = tmp.path().join("outside.sh");
        std::fs::write(&outside, "#!/bin/sh\necho nope\n").unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("escape.sh")).unwrap();

        let manifest = test_manifest(true);

        for argv in [
            vec!["sh".into(), "-c".into(), "echo hi".into()],
            vec!["bash".into(), "-c".into(), "echo hi".into()],
            vec!["git".into(), "status".into()],
            vec!["./escape.sh".into()],
            vec!["/bin/echo".into(), "hi".into()],
        ] {
            let req = CommandRunRequest {
                argv,
                cwd: None,
                timeout_secs: Some(5),
            };
            assert!(run_confined_command(&manifest, &ws, &ws, &req)
                .await
                .is_err());
        }

        // Escape via cwd
        let bad_cwd = CommandRunRequest {
            argv: vec!["printf".into(), "ok".into()],
            cwd: Some("..".into()),
            timeout_secs: Some(5),
        };
        assert!(run_confined_command(&manifest, &ws, &ws, &bad_cwd)
            .await
            .is_err());

        // Missing CodeExec capability
        let no_exec = test_manifest(false);
        let ok_req = CommandRunRequest {
            argv: vec!["printf".into(), "ok".into()],
            cwd: None,
            timeout_secs: Some(5),
        };
        assert!(run_confined_command(&no_exec, &ws, &ws, &ok_req)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn enforces_timeout_and_sanitizes_secret_env_vars() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = test_manifest(true);

        // Timeout test
        let slow = CommandRunRequest {
            argv: vec!["sleep".into(), "10".into()],
            cwd: None,
            timeout_secs: Some(1),
        };
        let out = run_confined_command(&manifest, tmp.path(), tmp.path(), &slow)
            .await
            .unwrap();
        assert!(out.timed_out);
        assert!(!out.succeeded());

        // Env hygiene test
        let env_map = build_sanitized_env();
        let keys: Vec<String> = env_map
            .iter()
            .filter_map(|(k, _)| k.to_str().map(String::from))
            .collect();
        assert!(keys.contains(&"CI".to_string()));
        assert!(keys.contains(&"NO_COLOR".to_string()));
        assert!(!keys.iter().any(|k| {
            k.contains("SECRET")
                || k.contains("TOKEN")
                || k.contains("API_KEY")
                || k.starts_with("LD_")
                || k.starts_with("DYLD_")
        }));
    }
}
