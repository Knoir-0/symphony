use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use symphony_core::domain::{CapabilityManifest, NodeCapability};
use symphony_core::{Result, SymphonyError};
use tokio::io::AsyncReadExt;

use crate::authorize_workspace_access;
use crate::sandbox::{OsShellSandbox, SandboxLaunchSpec};
use crate::shell_policy::{parse_shell_command, unwrap_command_wrappers};

const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const HEAD_CAPTURE_BYTES: usize = 16 * 1024;
const TAIL_CAPTURE_BYTES: usize = MAX_OUTPUT_BYTES - HEAD_CAPTURE_BYTES;
/// Maximum allowed byte length for a `run_shell` / verification command string.
pub const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// Maximum character length for single-line command previews in reports and approval headers.
pub const SUMMARY_COMMAND_PREVIEW_CHARS: usize = 160;

/// Formats a shell command into a compact single-line preview capped at `max_chars` Unicode scalar values.
pub fn format_command_preview(cmd: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let single_line = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let clipped: String = prefix.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", clipped.trim_end())
    } else {
        prefix
    }
}

/// Drains an async pipe into a bounded head + rolling-tail buffer so long command
/// outputs never block the child process and always preserve the final error/summary lines.
async fn read_pipe_head_tail<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> String {
    let mut head: Vec<u8> = Vec::new();
    let mut tail: Vec<u8> = Vec::new();
    let mut omitted_bytes: usize = 0;
    let mut chunk = [0u8; 8192];

    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                let mut slice = &chunk[..n];
                if head.len() < HEAD_CAPTURE_BYTES {
                    let take = (HEAD_CAPTURE_BYTES - head.len()).min(slice.len());
                    head.extend_from_slice(&slice[..take]);
                    slice = &slice[take..];
                }
                if !slice.is_empty() {
                    tail.extend_from_slice(slice);
                    if tail.len() > TAIL_CAPTURE_BYTES * 2 {
                        let drop_n = tail.len() - TAIL_CAPTURE_BYTES;
                        tail.drain(..drop_n);
                        omitted_bytes = omitted_bytes.saturating_add(drop_n);
                    }
                }
            }
            Err(_) => break,
        }
    }

    if tail.len() > TAIL_CAPTURE_BYTES {
        let drop_n = tail.len() - TAIL_CAPTURE_BYTES;
        tail.drain(..drop_n);
        omitted_bytes = omitted_bytes.saturating_add(drop_n);
    }

    if omitted_bytes == 0 {
        head.extend_from_slice(&tail);
        return String::from_utf8_lossy(&head).into_owned();
    }

    let head_str = String::from_utf8_lossy(&head);
    let tail_str = String::from_utf8_lossy(&tail);
    format!(
        "{}\n...[omitted {} bytes of command output]...\n{}",
        head_str.trim_end_matches('\n'),
        omitted_bytes,
        tail_str.trim_start_matches('\n')
    )
}

/// Structured pass/fail report produced by the `symphony-exec` Verifier runner (`PLAN.md` §6.3 & §8.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationReport {
    pub command: String,
    pub passed: bool,
    pub timed_out: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub summary: String,
    pub executed_at: DateTime<Utc>,
}

/// Inspects standard project manifests in `repo_root` to suggest a deterministic test command.
pub fn detect_default_test_command(repo_root: &Path) -> Option<String> {
    if repo_root.join("Cargo.toml").is_file() {
        return Some("cargo test".to_string());
    }
    if repo_root.join("package.json").is_file() {
        if let Ok(raw) = std::fs::read_to_string(repo_root.join("package.json")) {
            if raw.contains("\"test\"") && !raw.contains("no test specified") {
                return Some("npm test".to_string());
            }
            if raw.contains("\"build\"") {
                return Some("npm run build".to_string());
            }
        }
    }
    if repo_root.join("pyproject.toml").is_file()
        || repo_root.join("pytest.ini").is_file()
        || repo_root.join("tests").is_dir() && repo_root.join("requirements.txt").is_file()
    {
        return Some("python3 -m unittest discover".to_string());
    }
    if repo_root.join("go.mod").is_file() {
        return Some("go test ./...".to_string());
    }
    if repo_root.join("build.gradle.kts").is_file() || repo_root.join("build.gradle").is_file() {
        if repo_root.join("gradlew").is_file() {
            return Some("./gradlew test".to_string());
        }
        return Some("gradle test".to_string());
    }
    if repo_root.join("pom.xml").is_file() {
        if repo_root.join("mvnw").is_file() {
            return Some("./mvnw test".to_string());
        }
        return Some("mvn test".to_string());
    }
    if repo_root.join("Package.swift").is_file() {
        return Some("swift test".to_string());
    }
    if dir_has_file_extension(repo_root, ".sln") || dir_has_file_extension(repo_root, ".csproj") {
        return Some("dotnet test".to_string());
    }
    if repo_root.join("CMakeLists.txt").is_file() {
        if repo_root.join("build").is_dir() {
            return Some(
                "cmake --build build && ctest --test-dir build --output-on-failure".to_string(),
            );
        }
        return Some(
            "cmake -B build && cmake --build build && ctest --test-dir build --output-on-failure"
                .to_string(),
        );
    }
    if repo_root.join("meson.build").is_file() {
        if repo_root.join("builddir").is_dir() {
            return Some("meson test -C builddir".to_string());
        }
        return Some("meson setup builddir && meson test -C builddir".to_string());
    }
    if repo_root.join("Makefile").is_file() {
        if let Ok(mk) = std::fs::read_to_string(repo_root.join("Makefile")) {
            if mk.contains("\ntest:") || mk.starts_with("test:") {
                return Some("make test".to_string());
            }
        }
    }
    None
}

pub(crate) fn dir_has_file_extension(dir: &Path, dot_ext: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.path().is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.len() > dot_ext.len() && name.ends_with(dot_ext))
    })
}

/// Validates that a verification command does not contain destructive privilege-escalation or host-escape patterns.
pub fn validate_verification_command(cmd: &str) -> Result<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return Err(SymphonyError::Validation(
            "verification command cannot be empty".into(),
        ));
    }
    if trimmed.len() > MAX_COMMAND_BYTES {
        return Err(SymphonyError::Validation(format!(
            "verification command exceeds {MAX_COMMAND_BYTES} byte limit"
        )));
    }

    let forbidden = [
        "sudo ",
        "rm -rf /",
        "mkfs",
        "shutdown",
        "reboot",
        "launchctl ",
        "systemctl ",
        "dd if=",
        "> /etc/",
    ];
    let lower = trimmed.to_ascii_lowercase();
    for pat in forbidden {
        if lower.contains(pat) {
            return Err(SymphonyError::Validation(format!(
                "verification command rejected by sandbox policy (matched '{pat}')"
            )));
        }
    }

    // Also run the parsed shell analyzer for hard safety invariants across chains, subshells,
    // and command wrappers (`env`, `nohup`, `command`, `timeout`, `xargs`, etc.).
    let parsed = parse_shell_command(trimmed);
    for seg in &parsed.segments {
        if let Some(reason) =
            symphony_core::permissions::hard_denied_shell_segment(&seg.normalized_command())
        {
            return Err(SymphonyError::Validation(format!(
                "verification command rejected by sandbox policy ({reason})"
            )));
        }
        for inner_argv in unwrap_command_wrappers(&seg.argv) {
            if let Some(reason) =
                symphony_core::permissions::hard_denied_shell_segment(&inner_argv.join(" "))
            {
                return Err(SymphonyError::Validation(format!(
                    "verification command rejected by sandbox policy ({reason})"
                )));
            }
        }
    }
    Ok(trimmed.to_string())
}

/// Executes a bounded, non-interactive verification/test command inside the isolated git worktree
/// on an authorized `code_exec` host (`PLAN.md` §4.3 & §6.3).
pub async fn run_sandboxed_verification(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    worktree_path: &Path,
    explicit_command: Option<&str>,
    timeout: Duration,
) -> Result<VerificationReport> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }

    let canon_wt = authorize_workspace_access(host_manifest, workspace_root, worktree_path)?;

    let resolved_cmd = explicit_command
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| detect_default_test_command(&canon_wt))
        .unwrap_or_else(|| "git diff --check HEAD".to_string());

    let safe_cmd = validate_verification_command(&resolved_cmd)?;
    // Verify any shell write redirections stay confined to `canon_wt`.
    for seg in &parse_shell_command(&safe_cmd).segments {
        for target in &seg.write_targets {
            let p = Path::new(target);
            if p.is_absolute() {
                let mut probe = p;
                while !probe.exists() {
                    if let Some(parent) = probe.parent() {
                        probe = parent;
                    } else {
                        break;
                    }
                }
                let ok = probe
                    .canonicalize()
                    .map(|c| c.starts_with(&canon_wt))
                    .unwrap_or(false);
                if !ok {
                    return Err(SymphonyError::Validation(format!(
                        "verification command write redirection `{target}` escapes confined worktree"
                    )));
                }
            } else if let Some(reason) = symphony_core::permissions::hard_denied_path(target, true)
            {
                return Err(SymphonyError::Validation(format!(
                    "verification command write redirection rejected ({reason})"
                )));
            }
        }
    }
    let started = Instant::now();

    struct ScopedTempDir {
        path: std::path::PathBuf,
    }
    impl ScopedTempDir {
        fn new() -> std::io::Result<Self> {
            let path =
                std::env::temp_dir().join(format!("symphony-shell-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path)?;
            Ok(Self { path })
        }
    }
    impl Drop for ScopedTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    let scoped_tmp = ScopedTempDir::new().map_err(|e| {
        SymphonyError::Exec(format!(
            "failed to create scoped temp directory for OS sandbox: {e}"
        ))
    })?;
    let launch_spec = SandboxLaunchSpec::new(&safe_cmd, &canon_wt, &scoped_tmp.path);
    let mut cmd = OsShellSandbox.build_command(&launch_spec)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| SymphonyError::Exec(format!("failed spawning verification runner: {e}")))?;

    #[cfg(unix)]
    struct ProcessGroupKillGuard {
        pgid: Option<i32>,
    }
    #[cfg(unix)]
    impl ProcessGroupKillGuard {
        fn new(pid: Option<u32>) -> Self {
            Self {
                pgid: pid.and_then(|p| i32::try_from(p).ok()),
            }
        }
        fn kill_now(&mut self) {
            if let Some(pgid) = self.pgid.take() {
                if pgid > 0 {
                    // SAFETY: `pgid` was created via `process_group(0)` for this child.
                    unsafe {
                        libc::kill(-pgid, libc::SIGKILL);
                    }
                }
            }
        }
        fn disarm(&mut self) {
            self.pgid = None;
        }
    }
    #[cfg(unix)]
    impl Drop for ProcessGroupKillGuard {
        fn drop(&mut self) {
            self.kill_now();
        }
    }
    #[cfg(unix)]
    let mut pg_guard = ProcessGroupKillGuard::new(child.id());

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let read_stdout = tokio::spawn(async move {
        if let Some(out) = stdout_pipe {
            read_pipe_head_tail(out).await
        } else {
            String::new()
        }
    });

    let read_stderr = tokio::spawn(async move {
        if let Some(err) = stderr_pipe {
            read_pipe_head_tail(err).await
        } else {
            String::new()
        }
    });

    let wait_res = tokio::time::timeout(timeout, child.wait()).await;
    let duration_ms = started.elapsed().as_millis() as u64;

    let (timed_out, exit_code, passed) = match wait_res {
        Ok(Ok(status)) => {
            #[cfg(unix)]
            pg_guard.disarm();
            (false, status.code(), status.success())
        }
        Ok(Err(e)) => {
            #[cfg(unix)]
            pg_guard.kill_now();
            return Err(SymphonyError::Exec(format!(
                "verification process wait failed: {e}"
            )));
        }
        Err(_) => {
            #[cfg(unix)]
            pg_guard.kill_now();
            let _ = child.kill().await;
            (true, None, false)
        }
    };

    let stdout = read_stdout.await.unwrap_or_default();
    let stderr = read_stderr.await.unwrap_or_default();

    let cmd_preview = format_command_preview(&safe_cmd, SUMMARY_COMMAND_PREVIEW_CHARS);
    let summary = if timed_out {
        format!("TIMED OUT after {}ms running `{cmd_preview}`", duration_ms)
    } else if passed {
        format!(
            "PASSED in {}ms (`{cmd_preview}`, exit {})",
            duration_ms,
            exit_code.unwrap_or(0)
        )
    } else {
        format!(
            "FAILED in {}ms (`{cmd_preview}`, exit {:?})",
            duration_ms, exit_code
        )
    };

    Ok(VerificationReport {
        command: safe_cmd,
        passed,
        timed_out,
        exit_code,
        duration_ms,
        stdout,
        stderr,
        summary,
        executed_at: Utc::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_pipe_head_tail_preserves_start_and_end_when_exceeding_cap() {
        let mut payload = String::from("START_MARKER\n");
        for i in 0..3_000 {
            payload.push_str(&format!("middle line {i:04} with filler padding bytes\n"));
        }
        payload.push_str("END_ERROR_MARKER: assertion failed\n");
        assert!(payload.len() > MAX_OUTPUT_BYTES);

        let captured = read_pipe_head_tail(payload.as_bytes()).await;
        assert!(captured.starts_with("START_MARKER"));
        assert!(captured.contains("omitted"));
        assert!(captured.ends_with("END_ERROR_MARKER: assertion failed\n"));
    }

    #[test]
    fn validate_verification_command_allows_up_to_16kb_and_rejects_over_limit() {
        let prefix = "echo ";
        let medium = format!("{prefix}{}", "a".repeat(2_000));
        assert!(validate_verification_command(&medium).is_ok());

        let exact_limit = format!("{prefix}{}", "a".repeat(MAX_COMMAND_BYTES - prefix.len()));
        assert_eq!(exact_limit.len(), MAX_COMMAND_BYTES);
        assert!(validate_verification_command(&exact_limit).is_ok());

        let over_limit = format!("{exact_limit}a");
        assert_eq!(over_limit.len(), MAX_COMMAND_BYTES + 1);
        let err = validate_verification_command(&over_limit).unwrap_err();
        assert!(err.to_string().contains(&MAX_COMMAND_BYTES.to_string()));
    }

    #[test]
    fn format_command_preview_collapses_newlines_and_caps_length() {
        assert_eq!(format_command_preview("cargo test", 160), "cargo test");
        assert_eq!(
            format_command_preview("python3 -c '\nprint(1)\n  print(2)\n'", 160),
            "python3 -c ' print(1) print(2) '"
        );

        let long_unicode = format!("echo {}", "é".repeat(300));
        let preview = format_command_preview(&long_unicode, SUMMARY_COMMAND_PREVIEW_CHARS);
        assert!(preview.chars().count() <= SUMMARY_COMMAND_PREVIEW_CHARS);
        assert!(preview.ends_with('…'));
        assert!(preview.starts_with("echo é"));
    }

    #[test]
    fn validate_verification_command_blocks_wrapped_hard_denied_commands() {
        assert!(validate_verification_command("env sudo whoami").is_err());
        assert!(validate_verification_command("nohup git push").is_err());
        assert!(validate_verification_command("timeout 5 rm -rf ~/Documents").is_err());
    }
}
