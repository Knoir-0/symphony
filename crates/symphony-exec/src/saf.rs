//! Platform hook for read-only Android Storage Access Framework (SAF) folder workspaces.
//!
//! `symphony-exec` stays pure Rust with zero Android/JNI dependencies; `symphony-app` registers
//! the Kotlin/JNI-backed implementation at startup on `#[cfg(target_os = "android")]`.

use std::sync::{Arc, OnceLock, RwLock};

use symphony_core::Result;

/// Maximum byte size read from a single SAF document in `read_file`.
pub const MAX_SAF_READ_BYTES: usize = 512 * 1024;

/// Read-only workspace inspection primitives backed by Android's Storage Access Framework
/// (`DocumentsContract` / `ContentResolver`).
pub trait SafWorkspaceProvider: Send + Sync {
    fn folder_display_name(&self, tree_uri: &str) -> Option<String> {
        let _ = tree_uri;
        None
    }

    fn list_dir(&self, tree_uri: &str, rel_path: &str, max_depth: usize) -> Result<String>;

    fn find_files(&self, tree_uri: &str, pattern: &str, max_results: usize) -> Result<String>;

    fn read_file_bytes(&self, tree_uri: &str, rel_path: &str, max_bytes: usize) -> Result<Vec<u8>>;

    #[allow(clippy::too_many_arguments)]
    fn grep_search(
        &self,
        tree_uri: &str,
        query: &str,
        path_filter: Option<&str>,
        file_glob: Option<&str>,
        context_lines: usize,
        case_sensitive: bool,
        max_matches: usize,
    ) -> Result<String>;
}

static SAF_PROVIDER: OnceLock<RwLock<Option<Arc<dyn SafWorkspaceProvider>>>> = OnceLock::new();

fn saf_provider_cell() -> &'static RwLock<Option<Arc<dyn SafWorkspaceProvider>>> {
    SAF_PROVIDER.get_or_init(|| RwLock::new(None))
}

/// Returns `true` when `path` is an Android SAF `content://` tree URI.
pub fn is_saf_tree_uri(path: &str) -> bool {
    path.trim().starts_with("content://")
}

/// Registers the platform SAF workspace provider (called once from Android JNI initialization).
pub fn register_saf_workspace_provider(provider: Arc<dyn SafWorkspaceProvider>) {
    if let Ok(mut guard) = saf_provider_cell().write() {
        *guard = Some(provider);
    }
}

/// Returns the registered SAF workspace provider, if any.
pub fn saf_workspace_provider() -> Option<Arc<dyn SafWorkspaceProvider>> {
    saf_provider_cell()
        .read()
        .ok()
        .and_then(|guard| guard.clone())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use serde_json::json;
    use symphony_core::domain::{
        CapabilityManifest, ComputeTelemetry, CpuArch, NodeCapability, NodeId, NodeLifecycleState,
        OsFamily, PowerTelemetry, ThermalStatus,
    };
    use symphony_core::Result;

    use super::{is_saf_tree_uri, register_saf_workspace_provider, SafWorkspaceProvider};
    use crate::execute_exec_tool;

    struct MockSafProvider;

    impl SafWorkspaceProvider for MockSafProvider {
        fn folder_display_name(&self, _tree_uri: &str) -> Option<String> {
            Some("Notes".into())
        }

        fn list_dir(&self, _tree_uri: &str, _rel_path: &str, _max_depth: usize) -> Result<String> {
            Ok("todo.md\njournal/".into())
        }

        fn find_files(
            &self,
            _tree_uri: &str,
            _pattern: &str,
            _max_results: usize,
        ) -> Result<String> {
            Ok("todo.md".into())
        }

        fn read_file_bytes(
            &self,
            _tree_uri: &str,
            _rel_path: &str,
            _max_bytes: usize,
        ) -> Result<Vec<u8>> {
            Ok(b"# Notes\nBuy milk\n".to_vec())
        }

        fn grep_search(
            &self,
            _tree_uri: &str,
            _query: &str,
            _path_filter: Option<&str>,
            _file_glob: Option<&str>,
            _context_lines: usize,
            _case_sensitive: bool,
            _max_matches: usize,
        ) -> Result<String> {
            Ok("todo.md:2: Buy milk".into())
        }
    }

    fn android_readonly_manifest() -> CapabilityManifest {
        CapabilityManifest {
            node_id: NodeId::new("node_android_saf_test").unwrap(),
            display_name: "Pixel".into(),
            os: OsFamily::Android,
            arch: CpuArch::Arm64,
            state: NodeLifecycleState::IdleEligible,
            power: PowerTelemetry {
                on_ac: true,
                battery_pct: 90,
                thermal: ThermalStatus::Nominal,
                battery_temp_c: None,
                silicon_temp_c: None,
                gpu_temp_c: None,
            },
            compute: ComputeTelemetry {
                share_enabled: false,
                loaded_model: None,
                param_billions: 4,
                context_length: 8_192,
                bench_tok_per_sec: 12.0,
                free_mem_mb: 6_000,
                supports_vision: false,
                supports_audio: false,
            },
            capabilities: vec![NodeCapability::Inference, NodeCapability::CodeExec],
        }
    }

    #[tokio::test]
    async fn saf_tools_allow_readonly_and_block_mutations() {
        assert!(is_saf_tree_uri(
            "content://com.android.externalstorage.documents/tree/primary%3ANotes"
        ));
        assert!(!is_saf_tree_uri("/Users/dev/notes"));

        register_saf_workspace_provider(Arc::new(MockSafProvider));
        let manifest = android_readonly_manifest();
        let uri = Path::new("content://com.android.externalstorage.documents/tree/primary%3ANotes");

        let list_out = execute_exec_tool(&manifest, uri, uri, "list_dir", &json!({}))
            .await
            .unwrap();
        assert!(list_out.success);
        assert!(list_out.output.contains("todo.md"));

        let read_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "read", "path": "todo.md"}),
        )
        .await
        .unwrap();
        assert!(read_out.success);
        assert!(read_out.output.contains("1 | # Notes"));
        assert!(read_out.output.contains("2 | Buy milk"));

        let write_out = execute_exec_tool(
            &manifest,
            uri,
            uri,
            "file",
            &json!({"action": "write", "path": "todo.md", "content": "nope"}),
        )
        .await
        .unwrap();
        assert!(!write_out.success);
        assert!(write_out.output.contains("read-only"));

        let shell_out =
            execute_exec_tool(&manifest, uri, uri, "run_shell", &json!({"command": "ls"}))
                .await
                .unwrap();
        assert!(!shell_out.success);

        let git_out = execute_exec_tool(&manifest, uri, uri, "git", &json!({"action": "status"}))
            .await
            .unwrap();
        assert!(!git_out.success);
    }
}
