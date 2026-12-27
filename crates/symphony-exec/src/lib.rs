//! `symphony-exec` — Scoped file/shell/test/read-only git tools
//! for explicitly authorized `code_exec` hosts (`PLAN.md` §4.3, §6.4, §9 Phase 4).

pub mod agent_tools;
pub mod checkpoints;
pub mod git;
pub mod ingest;
pub mod js_runtime;
pub mod runner;
pub mod saf;
pub mod shell_policy;
pub mod tools;

use std::path::{Path, PathBuf};

use symphony_core::domain::{CapabilityManifest, NodeCapability};
use symphony_core::{Result, SymphonyError};

pub use agent_tools::{
    detect_default_linter_command, execute_exec_tool, ToolExecutionOutput, MAX_TOOL_OUTPUT_CHARS,
};
pub use checkpoints::{
    create_checkpoint_commit, current_git_branch, ensure_automation_worktree,
    get_checkpoint_file_diff, is_git_repo_with_head, list_dirty_worktree_files,
    slugify_branch_segment, undo_checkpoint_commits, CheckpointFileStat,
    CreateCheckpointCommitRequest, CreatedCheckpointCommit, GitUndoConflict, GitUndoOutcome,
    UndoTargetCommit, WorktreeBranchInfo,
};
pub use git::{inspect_git_repository, GitRepoMetadata};
pub use ingest::truncate_head_tail;
pub use js_runtime::{
    execute_custom_js_tool, JsToolCapabilities, JsToolExecutionResult, JsToolRunRequest,
};
pub use runner::{
    detect_default_test_command, run_sandboxed_verification, validate_verification_command,
    VerificationReport,
};
pub use saf::{
    is_saf_tree_uri, register_saf_workspace_provider, saf_workspace_provider, SafWorkspaceProvider,
    MAX_SAF_READ_BYTES,
};
pub use shell_policy::{
    evaluate_shell_command, parse_shell_command, DirectWorktreeSandbox, ParsedShellCommand,
    ParsedShellSegment, ShellSandboxBackend,
};
pub use tools::{
    apply_coder_llm_output, apply_file_changes, apply_unified_diff_patch, extract_interface_hints,
    extract_unified_diff_block, parse_coder_file_changes, read_confined_files,
    resolve_confined_relative_path, snapshot_workspace_files, ApplyChangesResult, FileChangeSpec,
    WorkspaceFileContent, WorkspaceFileSummary, WorkspaceSnapshot,
};

/// Resolves the Git repository root for a workspace or isolated Symphony worktree path.
///
/// Returns `Some(path)` directly when `path/.git` exists. When `path` is a subdirectory
/// inside a Symphony-managed worktree (`<ws>/.symphony/worktrees/<id>/<rel>`), walks up
/// only to that worktree's checkout root so subdirectory worktrees retain full Git support
/// without ever escaping into an unrelated parent repository.
pub fn find_workspace_git_root(path: &Path) -> Option<PathBuf> {
    if path.join(".git").exists() {
        return Some(path.to_path_buf());
    }
    let mut cur = path.parent();
    while let Some(dir) = cur {
        let is_symphony_worktree_checkout = dir
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "worktrees")
            && dir
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.file_name())
                .is_some_and(|n| n == ".symphony");
        if is_symphony_worktree_checkout {
            return dir.join(".git").exists().then(|| dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

/// Ensures the target host explicitly advertises the opt-in `code_exec` capability
/// and that `requested_path` stays strictly inside `workspace_root`.
pub fn authorize_workspace_access(
    host_manifest: &CapabilityManifest,
    workspace_root: &Path,
    requested_path: &Path,
) -> Result<PathBuf> {
    if !host_manifest.has_capability(NodeCapability::CodeExec) {
        return Err(SymphonyError::Validation(format!(
            "node {} does not have opt-in code_exec authorization",
            host_manifest.node_id
        )));
    }
    let canon_root = workspace_root.canonicalize()?;
    let canon_req = requested_path.canonicalize()?;
    if !canon_req.starts_with(&canon_root) {
        return Err(SymphonyError::Validation(
            "requested tool path escapes registered workspace root".into(),
        ));
    }
    Ok(canon_req)
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use chrono::Utc;
    use symphony_core::domain::{
        ComputeTelemetry, CpuArch, NodeId, NodeLifecycleState, OsFamily, PowerTelemetry,
        RegisteredWorkspace, ThermalStatus,
    };
    use uuid::Uuid;

    use super::*;

    fn test_manifest(with_code_exec: bool) -> CapabilityManifest {
        let mut caps = vec![NodeCapability::Inference];
        if with_code_exec {
            caps.push(NodeCapability::CodeExec);
        }
        CapabilityManifest {
            node_id: NodeId::new("node_dev_host").unwrap(),
            display_name: "Dev Host".into(),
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
                param_billions: 32,
                context_length: 32_768,
                bench_tok_per_sec: 28.0,
                free_mem_mb: 24_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: caps,
        }
    }

    fn init_temp_git_repo(dir: &Path) -> RegisteredWorkspace {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/math.py"),
            "def add(a: int, b: int) -> int:\n    return a + b\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("test_math.py"),
            "import unittest\nfrom src.math import add\n\nclass MathTest(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();

        let run = |args: &[&str]| {
            let st = Command::new("git")
                .current_dir(dir)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {:?} failed", args);
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.name", "Test User"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["add", "."]);
        run(&["commit", "-m", "Initial commit"]);

        let meta = inspect_git_repository(dir).unwrap();
        RegisteredWorkspace {
            id: Uuid::now_v7(),
            name: meta.repo_name,
            root_path: meta.root_path,
            default_branch: meta.default_branch,
            test_command: Some("python3 -m unittest -v".into()),
            owner_node_id: Some(NodeId::new("node_dev_host").unwrap()),
            owner_display_name: Some("Dev Host".into()),
            owner_platform: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn rejects_unauthorized_hosts_and_workspace_escapes() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("repo");
        let outside = tmp.path().join("secret.txt");
        std::fs::create_dir_all(&ws).unwrap();
        let inside = ws.join("README.md");
        std::fs::write(&inside, "ok").unwrap();
        std::fs::write(&outside, "nope").unwrap();

        let unauthorized = test_manifest(false);
        assert!(authorize_workspace_access(&unauthorized, &ws, &inside).is_err());

        let authorized = test_manifest(true);
        assert!(authorize_workspace_access(&authorized, &ws, &inside).is_ok());
        assert!(authorize_workspace_access(&authorized, &ws, &outside).is_err());
        assert!(resolve_confined_relative_path(&ws, "../secret.txt").is_err());
        assert!(resolve_confined_relative_path(&ws, ".git/config").is_err());
        assert!(resolve_confined_relative_path(&ws, "/etc/passwd").is_err());
    }

    #[tokio::test]
    async fn workspace_snapshot_edit_and_verification_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_dir = tmp.path().join("sample-service");
        let ws = init_temp_git_repo(&repo_dir);
        let manifest = test_manifest(true);
        let ws_root = PathBuf::from(&ws.root_path);

        // 1. Snapshot workspace files & interface hints
        let snap = snapshot_workspace_files(&manifest, &ws_root, 50, 2048).unwrap();
        assert_eq!(snap.total_tracked_files, 2);
        assert!(snap
            .files
            .iter()
            .any(|f| f.path == "src/math.py"
                && f.interface_hints.iter().any(|h| h.contains("def add"))));

        // 2. Apply multi-file Coder LLM output (`<file path="...">`) inside workspace
        let coder_output = r#"
Here are the updated multi-file changes:

<file path="src/math.py">
def add(a: int, b: int) -> int:
    return a + b

def multiply(a: int, b: int) -> int:
    return a * b
</file>

<file path="test_math.py">
import unittest
from src.math import add, multiply

class MathTest(unittest.TestCase):
    def test_add(self):
        self.assertEqual(add(2, 3), 5)

    def test_multiply(self):
        self.assertEqual(multiply(4, 6), 24)

if __name__ == '__main__':
    unittest.main()
</file>
"#;
        let applied = apply_coder_llm_output(&manifest, &ws_root, coder_output).unwrap();
        assert_eq!(applied.modified_files.len(), 2);

        // 3. Run sandboxed verification tests inside workspace
        let report = run_sandboxed_verification(
            &manifest,
            &ws_root,
            &ws_root,
            ws.test_command.as_deref(),
            Duration::from_secs(15),
        )
        .await
        .unwrap();
        assert!(
            report.passed,
            "tests failed: {} {}",
            report.stdout, report.stderr
        );
    }

    #[test]
    fn detects_tier1_language_test_and_linter_commands() {
        // Gradle with wrapper
        let gradle = tempfile::tempdir().unwrap();
        std::fs::write(gradle.path().join("build.gradle.kts"), "").unwrap();
        std::fs::write(gradle.path().join("gradlew"), "#!/bin/sh\n").unwrap();
        assert_eq!(
            detect_default_test_command(gradle.path()).as_deref(),
            Some("./gradlew test")
        );
        assert_eq!(
            detect_default_linter_command(gradle.path()).as_deref(),
            Some("./gradlew check")
        );

        // Maven without wrapper
        let maven = tempfile::tempdir().unwrap();
        std::fs::write(maven.path().join("pom.xml"), "<project/>").unwrap();
        assert_eq!(
            detect_default_test_command(maven.path()).as_deref(),
            Some("mvn test")
        );
        assert_eq!(
            detect_default_linter_command(maven.path()).as_deref(),
            Some("mvn test-compile")
        );

        // SwiftPM
        let swift = tempfile::tempdir().unwrap();
        std::fs::write(
            swift.path().join("Package.swift"),
            "// swift-tools-version: 5.9\n",
        )
        .unwrap();
        assert_eq!(
            detect_default_test_command(swift.path()).as_deref(),
            Some("swift test")
        );
        assert_eq!(
            detect_default_linter_command(swift.path()).as_deref(),
            Some("swift build")
        );

        // .NET
        let dotnet = tempfile::tempdir().unwrap();
        std::fs::write(dotnet.path().join("Demo.csproj"), "<Project/>").unwrap();
        assert_eq!(
            detect_default_test_command(dotnet.path()).as_deref(),
            Some("dotnet test")
        );
        assert_eq!(
            detect_default_linter_command(dotnet.path()).as_deref(),
            Some("dotnet build --nologo")
        );

        // CMake
        let cmake = tempfile::tempdir().unwrap();
        std::fs::write(cmake.path().join("CMakeLists.txt"), "project(demo)\n").unwrap();
        assert_eq!(
            detect_default_test_command(cmake.path()).as_deref(),
            Some("cmake -B build && cmake --build build && ctest --test-dir build --output-on-failure")
        );
        std::fs::create_dir_all(cmake.path().join("build")).unwrap();
        assert_eq!(
            detect_default_test_command(cmake.path()).as_deref(),
            Some("cmake --build build && ctest --test-dir build --output-on-failure")
        );
        assert_eq!(
            detect_default_linter_command(cmake.path()).as_deref(),
            Some("cmake --build build")
        );
    }

    #[test]
    fn extracts_tier1_language_symbols_and_skips_build_artifacts() {
        // Kotlin / Java
        let kotlin = r#"
package com.example.app
data class User(val id: Long)
sealed class LoadState
object Registry
public suspend fun fetchUser(id: Long): User {
    val count = 1
}
"#;
        let kt_hints = extract_interface_hints(kotlin, 10);
        assert!(kt_hints.iter().any(|h| h.contains("data class User")));
        assert!(kt_hints
            .iter()
            .any(|h| h.contains("sealed class LoadState")));
        assert!(kt_hints.iter().any(|h| h.contains("object Registry")));
        assert!(kt_hints.iter().any(|h| h.contains("fetchUser")));
        assert!(!kt_hints.iter().any(|h| h.contains("val count")));

        // Swift
        let swift = r#"
public protocol CacheStore {}
public actor SessionManager {
    public func refresh(token: String) async throws {}
    init(url: URL) {}
}
extension SessionManager: Sendable {}
"#;
        let sw_hints = extract_interface_hints(swift, 10);
        assert!(sw_hints.iter().any(|h| h.contains("protocol CacheStore")));
        assert!(sw_hints.iter().any(|h| h.contains("actor SessionManager")));
        assert!(sw_hints.iter().any(|h| h.contains("func refresh")));
        assert!(sw_hints
            .iter()
            .any(|h| h.contains("extension SessionManager")));

        // C#
        let csharp = r#"
namespace Demo.Api;
public record UserDto(int Id, string Name);
public class UserService {
    public int Count = 0;
    public async Task<UserDto> GetUserAsync(int id, CancellationToken ct) {
        return new UserDto(id, "a");
    }
}
"#;
        let cs_hints = extract_interface_hints(csharp, 10);
        assert!(cs_hints.iter().any(|h| h.contains("namespace Demo.Api")));
        assert!(cs_hints.iter().any(|h| h.contains("public record UserDto")));
        assert!(cs_hints.iter().any(|h| h.contains("GetUserAsync")));
        assert!(!cs_hints.iter().any(|h| h.contains("Count = 0")));

        // C++
        let cpp = r#"
namespace engine {
template<typename T>
class RingBuffer {
    struct Slot { int value; };
};
}
"#;
        let cpp_hints = extract_interface_hints(cpp, 10);
        assert!(cpp_hints.iter().any(|h| h.contains("namespace engine")));
        assert!(cpp_hints.iter().any(|h| h.contains("template<typename T>")));
        assert!(cpp_hints.iter().any(|h| h.contains("class RingBuffer")));

        // Build artifact filtering (skips Tier 1 caches/binaries, preserves src/bin/)
        assert!(tools::should_skip_repo_path(".gradle/caches/foo.jar"));
        assert!(tools::should_skip_repo_path(".build/debug/App"));
        assert!(tools::should_skip_repo_path(
            "src/Api/obj/Debug/net8.0/Api.dll"
        ));
        assert!(tools::should_skip_repo_path(
            "src/Api/bin/Debug/net8.0/Api.pdb"
        ));
        assert!(tools::should_skip_repo_path("build/CMakeFiles/main.cpp.o"));
        assert!(tools::should_skip_repo_path("DerivedData/App/Info.plist"));
        assert!(!tools::should_skip_repo_path("src/bin/symphony.rs"));
        assert!(!tools::should_skip_repo_path("src/Main.kt"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_verification_command_kills_entire_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let manifest = test_manifest(true);

        let cmd_str = format!("sleep 30 & echo $! > {}; wait", pid_file.display());
        let handle = tokio::spawn({
            let wt = dir.path().to_path_buf();
            async move {
                run_sandboxed_verification(
                    &manifest,
                    &wt,
                    &wt,
                    Some(&cmd_str),
                    Duration::from_secs(30),
                )
                .await
            }
        });

        let mut child_pid: Option<i32> = None;
        for _ in 0..50 {
            if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<i32>() {
                    child_pid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pid = child_pid.expect("expected grandchild sleep PID to be recorded");

        handle.abort();
        let _ = handle.await;

        let mut exited = false;
        for _ in 0..25 {
            // SAFETY: signal 0 checks process existence without sending a signal.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 {
                exited = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            exited,
            "grandchild process {pid} should be killed when verification runner is dropped"
        );
    }

    #[test]
    fn find_workspace_git_root_handles_root_and_subdir_worktrees_without_escaping() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Plain repo root with `.git`
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        assert_eq!(find_workspace_git_root(&repo), Some(repo.clone()));

        // Arbitrary subdirectory of a parent repo must NOT escape to parent `.git`
        let subdir = repo.join("sub");
        std::fs::create_dir_all(&subdir).unwrap();
        assert_eq!(find_workspace_git_root(&subdir), None);

        // Subdirectory inside a Symphony-managed worktree resolves to that worktree's checkout root
        let wt_checkout = root
            .join("ws")
            .join(".symphony")
            .join("worktrees")
            .join("auto-12345678");
        let wt_subdir = wt_checkout.join("playground").join("games");
        std::fs::create_dir_all(&wt_subdir).unwrap();
        std::fs::write(wt_checkout.join(".git"), "gitdir: /tmp/fake\n").unwrap();
        assert_eq!(find_workspace_git_root(&wt_subdir), Some(wt_checkout));
    }
}
