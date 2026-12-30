//! `symphony-skills` — Unified agent Tool Registry, 3-tier `SKILL.md` playbook loader,
//! 23 built-in engineering playbooks, and persistent MCP client integration.

pub mod builtin_skills;
pub mod custom_tools;
pub mod loader;
pub mod mcp;
pub mod registry;

pub use builtin_skills::embedded_builtin_skills;
pub use custom_tools::{
    default_global_tools_dir, delete_custom_tool, parse_custom_tool_source, save_custom_tool,
    strip_top_level_exports, validate_custom_tool_name, CustomToolCatalog, CustomToolDocument,
};
pub use loader::{
    default_global_skills_dir, delete_custom_skill, load_disabled_skills, parse_skill_markdown,
    save_custom_skill, set_skill_enabled, SkillCatalog, SkillDocument, SkillScope, SkillSummary,
};
pub use mcp::{McpClientManager, McpServerConfig, McpServerStatus, McpTransport};
pub use registry::{
    is_builtin_tool_name, load_disabled_tools, normalize_legacy_tool_call, set_tool_enabled,
    ToolCategory, ToolDefinition, ToolFilter, ToolPermission, ToolRegistry,
};
pub use symphony_core::permissions::{
    FileAction, GitAction, MemoryAction, OrchestrationAction, PermissionApproval,
    PermissionApprovalInput, PermissionApprovalStatus, PermissionDecision, PermissionMatcher,
    PermissionPolicy, PermissionRule, PermissionRuleInput, PermissionScopeLevel, PolicyEvaluation,
    PolicyPreset, ToolInvocation, WebAction,
};

#[cfg(test)]
mod tests {
    use super::*;
    use symphony_core::domain::ModelTier;

    #[test]
    fn discovers_all_22_builtin_skills_and_respects_workspace_override_and_manifests() {
        let tmp = tempfile::tempdir().unwrap();
        let global_dir = tmp.path().join("global_skills");
        let ws_root = tmp.path().join("workspace");
        std::fs::create_dir_all(ws_root.join(".symphony/skills/bug-hunter-debugger")).unwrap();
        // Make this a Rust-only workspace.
        std::fs::write(ws_root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        std::fs::write(
            ws_root.join(".symphony/skills/bug-hunter-debugger/SKILL.md"),
            "---\nname: bug-hunter-debugger\ndescription: Custom repo debugger\nroles: [coder]\nauto_match: [bug]\n---\nCustom body",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(Some(&global_dir), Some(&ws_root));
        assert_eq!(catalog.list().len(), 22);
        assert!(catalog.get("mesh-delegation").is_none());
        assert!(catalog.get("tdd-and-testing").is_some());
        assert!(catalog.get("tdd-feature-builder").is_none());
        assert!(catalog.get("test-coverage-expander").is_none());
        assert!(catalog.get("ui-mockup-designer").is_some());
        assert!(catalog.get("api-contract-engineer").is_some());
        assert!(catalog.get("database-sql-engineer").is_some());
        assert!(catalog.get("cpp-systems-engineer").is_some());
        assert!(catalog.get("jvm-kotlin-java-engineer").is_some());
        assert!(catalog.get("swift-apple-engineer").is_some());
        assert!(catalog.get("csharp-dotnet-engineer").is_some());
        assert_eq!(
            catalog.get("shell-devops-engineer").unwrap().domain,
            "git_docs_ops"
        );

        let overridden = catalog.get("bug-hunter-debugger").unwrap();
        assert_eq!(overridden.scope, SkillScope::Workspace);
        assert_eq!(overridden.description, "Custom repo debugger");

        // Manifest detection: Rust skill active, other language skills and shell-devops-engineer
        // (no ops/CI manifests present) hidden for this Cargo-only workspace.
        let index = catalog.format_skill_index();
        assert!(index.contains("rust-systems-engineer"));
        assert!(index.contains("implementation-planner"));
        assert!(!index.contains("shell-devops-engineer"));
        assert!(!index.contains("python-backend-engineer"));
        assert!(!index.contains("go-backend-engineer"));
        assert!(!index.contains("cpp-systems-engineer"));
        assert!(!index.contains("jvm-kotlin-java-engineer"));
        assert!(!index.contains("swift-apple-engineer"));
        assert!(!index.contains("csharp-dotnet-engineer"));

        // Word-boundary auto_match: "specific" / "build" / "require" must not false-match short keywords.
        let no_false = catalog.auto_match("explain this specific requirement", 3);
        assert!(
            no_false.is_empty(),
            "unexpected matches: {:?}",
            no_false.iter().map(|s| &s.name).collect::<Vec<_>>()
        );

        let matched = catalog.auto_match("Please fix this rust clippy bug", 3);
        assert!(!matched.is_empty());
        assert!(matched
            .iter()
            .any(|s| s.name == "rust-systems-engineer" || s.name == "bug-hunter-debugger"));
    }

    #[test]
    fn registry_scopes_tools_by_role_filter_and_formats_openai_and_xml() {
        let reg = ToolRegistry::with_builtins();
        assert!(reg.get("apply_patch").is_none());
        assert!(reg.get("move_file").is_none());
        assert!(reg.get("delete_file").is_none());
        assert!(reg.get("read_file").is_none());
        assert!(reg.get("edit_file").is_none());
        assert!(reg.get("write_file").is_none());
        assert!(reg.get("git_read").is_none());
        assert!(reg.get("git_commit").is_none());
        assert!(reg.get("git_remote").is_none());
        assert!(reg.get("symbol_outline").is_none());
        assert!(reg.get("lookup_package_docs").is_none());
        assert!(reg.get("run_tests").is_none());
        assert!(reg.get("run_linter").is_none());
        assert!(reg.get("list_dir").is_none());
        assert!(reg.get("find_files").is_none());
        assert!(reg.get("grep_search").is_none());
        assert!(reg.get("web_search").is_none());
        assert!(reg.get("fetch_url").is_none());
        assert!(reg.get("web").is_some());
        assert!(reg.get("files").is_some());
        assert!(reg.get("file").is_some());
        assert!(reg.get("git").is_none());
        assert!(reg.get("memories").is_some());
        assert!(reg.get("memory").is_some());
        assert!(reg.get("symphony_status").is_some());
        assert!(reg.get("manage_goal").is_none());

        let plan_tools = reg.tools_for_mode(true);
        assert!(plan_tools.iter().all(|t| t.read_only));
        assert!(plan_tools.iter().any(|t| t.name == "memories"));
        assert!(plan_tools.iter().any(|t| t.name == "memory"));
        assert!(plan_tools.iter().any(|t| t.name == "files"));
        assert!(plan_tools.iter().any(|t| t.name == "file"));
        assert!(!plan_tools.iter().any(|t| t.name == "git"));
        assert!(!plan_tools.iter().any(|t| t.name == "run_shell"));
        // Web tools are hidden by default.
        assert!(!plan_tools.iter().any(|t| t.name == "web"));

        let agent_tools = reg.tools_for_mode(false);
        assert!(agent_tools.iter().any(|t| t.name == "file"));
        assert!(!agent_tools.iter().any(|t| t.name == "git"));
        assert!(agent_tools.iter().any(|t| t.name == "run_shell"));
        assert!(agent_tools.iter().any(|t| t.name == "symphony_status"));
        assert!(agent_tools.iter().any(|t| t.name == "delegate_subtasks"));
        assert!(!agent_tools.iter().any(|t| t.name == "manage_goal"));

        let opted_in = reg.tools_for_filter(&ToolFilter {
            read_only: false,
            allow_web_tools: true,
            allow_git_push: true,
            allow_delegation: false,
            allowed_permissions: None,
        });
        assert!(opted_in.iter().any(|t| t.name == "web"));
        assert!(!opted_in.iter().any(|t| t.name == "git"));
        assert!(!opted_in.iter().any(|t| t.name == "delegate_subtasks"));
        assert!(!opted_in.iter().any(|t| t.name == "symphony_status"));
        assert!(!opted_in.iter().any(|t| t.name == "manage_goal"));

        // Plan/read-only mode with delegation enabled exposes read-only context tools, not mutating goal lifecycle tools.
        assert!(plan_tools.iter().any(|t| t.name == "symphony_status"));
        assert!(plan_tools.iter().any(|t| t.name == "delegate_subtasks"));
        assert!(!plan_tools.iter().any(|t| t.name == "manage_goal"));

        let openai_json = ToolRegistry::to_openai_tools_json(&agent_tools);
        assert_eq!(openai_json.len(), agent_tools.len());
        assert_eq!(openai_json[0]["type"], "function");

        let xml_prompt = ToolRegistry::to_xml_tool_instructions(&plan_tools);
        assert!(xml_prompt.contains("<tool_call name="));
        assert!(xml_prompt.contains("files"));

        // Verify silent normalization of legacy list_dir/find_files/grep_search and singular/plural file/files mixups.
        let (n, a) = normalize_legacy_tool_call("list_dir", &serde_json::json!({"path": "src"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "list");
        assert_eq!(a["path"], "src");

        let (n, a) =
            normalize_legacy_tool_call("find_files", &serde_json::json!({"pattern": "*.rs"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "find");
        assert_eq!(a["pattern"], "*.rs");

        let (n, a) =
            normalize_legacy_tool_call("grep_search", &serde_json::json!({"query": "hello"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "grep");
        assert_eq!(a["query"], "hello");

        let (n, a) = normalize_legacy_tool_call("files", &serde_json::json!({"query": "hello"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "grep");

        let (n, a) =
            normalize_legacy_tool_call("files", &serde_json::json!({"pattern": "Cargo.toml"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "find");

        let (n, a) = normalize_legacy_tool_call("files", &serde_json::json!({"path": "crates"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "list");

        let (n, a) =
            normalize_legacy_tool_call("file", &serde_json::json!({"action": "list", "path": "."}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "list");

        let (n, a) = normalize_legacy_tool_call(
            "file",
            &serde_json::json!({"action": "grep", "query": "foo"}),
        );
        assert_eq!(n, "files");
        assert_eq!(a["action"], "grep");

        let (n, a) = normalize_legacy_tool_call(
            "files",
            &serde_json::json!({"action": "read", "path": "Cargo.toml"}),
        );
        assert_eq!(n, "file");
        assert_eq!(a["action"], "read");

        let (n, a) =
            normalize_legacy_tool_call("web_search", &serde_json::json!({"query": "rust"}));
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");

        let (n, a) = normalize_legacy_tool_call(
            "fetch_url",
            &serde_json::json!({"url": "https://example.com"}),
        );
        assert_eq!(n, "web");
        assert_eq!(a["action"], "fetch");

        let (n, a) =
            normalize_legacy_tool_call("web", &serde_json::json!({"url": "https://example.com"}));
        assert_eq!(n, "web");
        assert_eq!(a["action"], "fetch");

        let (n, a) = normalize_legacy_tool_call("web", &serde_json::json!({"query": "rust"}));
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");

        let (n, a) = normalize_legacy_tool_call(
            "web",
            &serde_json::json!({"action": "stackoverflow", "query": "borrow checker"}),
        );
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");
        assert_eq!(a["source"], "stackoverflow");

        let (n, a) = normalize_legacy_tool_call(
            "web",
            &serde_json::json!({"action": "github", "query": "tokio panic"}),
        );
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");
        assert_eq!(a["source"], "github_issues");

        let (n, a) =
            normalize_legacy_tool_call("github_repos", &serde_json::json!({"query": "tauri"}));
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");
        assert_eq!(a["source"], "github_repos");

        let (n, a) = normalize_legacy_tool_call(
            "web",
            &serde_json::json!({"action": "mdn", "query": "AbortController"}),
        );
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");
        assert_eq!(a["source"], "mdn");

        let (n, a) = normalize_legacy_tool_call("npm", &serde_json::json!({"query": "zod"}));
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");
        assert_eq!(a["source"], "packages");
        assert_eq!(a["ecosystem"], "npm");

        let (n, a) = normalize_legacy_tool_call(
            "web",
            &serde_json::json!({"action": "crates_io", "query": "serde"}),
        );
        assert_eq!(n, "web");
        assert_eq!(a["action"], "search");
        assert_eq!(a["source"], "packages");
        assert_eq!(a["ecosystem"], "cargo");

        // Shell-verb aliases normalize cleanly to canonical `file` / `files` actions.
        let (n, a) = normalize_legacy_tool_call(
            "file",
            &serde_json::json!({"action": "restore", "path": "src/lib.rs"}),
        );
        assert_eq!(n, "file");
        assert_eq!(a["action"], "revert");

        let (n, a) = normalize_legacy_tool_call(
            "file",
            &serde_json::json!({"action": "cp", "path": "a.rs", "dest_path": "b.rs"}),
        );
        assert_eq!(n, "file");
        assert_eq!(a["action"], "copy");

        let (n, a) = normalize_legacy_tool_call(
            "cp",
            &serde_json::json!({"path": "a.rs", "dest_path": "b.rs"}),
        );
        assert_eq!(n, "file");
        assert_eq!(a["action"], "copy");

        let (n, a) = normalize_legacy_tool_call("cat", &serde_json::json!({"path": "a.rs"}));
        assert_eq!(n, "file");
        assert_eq!(a["action"], "read");

        let (n, a) = normalize_legacy_tool_call("ls", &serde_json::json!({"path": "src"}));
        assert_eq!(n, "files");
        assert_eq!(a["action"], "list");

        let (n, a) = normalize_legacy_tool_call(
            "files",
            &serde_json::json!({"action": "diff", "path": "src/lib.rs"}),
        );
        assert_eq!(n, "file");
        assert_eq!(a["action"], "diff");
    }

    #[test]
    fn builtin_skills_reference_only_valid_registry_tools_and_conductor_sees_stack_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let ws_root = tmp.path().join("monorepo");
        std::fs::create_dir_all(ws_root.join("crates/core")).unwrap();
        std::fs::create_dir_all(ws_root.join("frontend/web")).unwrap();
        std::fs::write(
            ws_root.join("crates/core/Cargo.toml"),
            "[package]\nname = \"core\"\n",
        )
        .unwrap();
        std::fs::write(ws_root.join("frontend/web/package.json"), "{}").unwrap();

        let catalog = SkillCatalog::discover(None, Some(&ws_root));
        let reg = ToolRegistry::with_builtins();

        for skill in catalog.list() {
            for tool_name in &skill.recommended_tools {
                assert!(
                    reg.get(tool_name).is_some(),
                    "builtin skill '{}' references unknown tool '{}'",
                    skill.name,
                    tool_name
                );
            }
        }

        // Manifest detection finds Cargo.toml under crates/* and package.json under frontend/*.
        let index = catalog.format_skill_index();
        assert!(index.contains("rust-systems-engineer"));
        assert!(index.contains("typescript-js-engineer"));
        assert!(!index.contains("python-backend-engineer"));
        assert!(!index.contains("go-backend-engineer"));
    }

    #[test]
    fn auto_match_avoids_noisy_false_positives_and_ranks_phrases_and_inflections() {
        let tmp = tempfile::tempdir().unwrap();
        let ws_root = tmp.path().join("rust_repo");
        std::fs::create_dir_all(&ws_root).unwrap();
        std::fs::write(ws_root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

        let catalog = SkillCatalog::discover(None, Some(&ws_root));

        // Noisy prompts should not pull in unrelated playbooks.
        let build_fail = catalog.auto_match("why did the build fail?", 2);
        assert!(
            !build_fail.iter().any(|s| s.name == "tdd-and-testing"),
            "unexpected tdd-and-testing match: {:?}",
            build_fail.iter().map(|s| &s.name).collect::<Vec<_>>()
        );

        let failing_test = catalog.auto_match("fix the failing rust test", 2);
        let names: Vec<&str> = failing_test.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"bug-hunter-debugger"));
        assert!(names.contains(&"rust-systems-engineer"));
        assert!(!names.contains(&"tdd-and-testing"));

        let which_commit = catalog.auto_match("which commit broke this?", 2);
        assert!(!which_commit.iter().any(|s| s.name == "git-pr-author"));

        let design_doc = catalog.auto_match("read the design document", 2);
        assert!(!design_doc.iter().any(|s| s.name == "api-docs-writer"));

        let ws_mem = catalog.auto_match("save this note to workspace memory", 2);
        assert!(!ws_mem.iter().any(|s| s.name == "performance-profiler"));

        // Plural and verb inflection matching works at word boundaries.
        let inflected =
            catalog.auto_match("fix these bugs across multiple crates while refactoring", 3);
        let inflected_names: Vec<&str> = inflected.iter().map(|s| s.name.as_str()).collect();
        assert!(inflected_names.contains(&"bug-hunter-debugger"));
        assert!(inflected_names.contains(&"rust-systems-engineer"));
        assert!(inflected_names.contains(&"safe-refactor"));

        let vulns = catalog.auto_match("scan for security vulnerabilities", 2);
        assert_eq!(vulns[0].name, "security-auditor");

        // Multi-word phrase outranks a single-word match.
        let add_unit = catalog.auto_match("write unit tests for parser", 2);
        assert_eq!(add_unit[0].name, "tdd-and-testing");
    }

    #[test]
    fn tier1_language_playbooks_detect_manifests_and_extension_globs() {
        // C# / .NET via *.csproj glob in monorepo subdir
        let dotnet_tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dotnet_tmp.path().join("services/api")).unwrap();
        std::fs::write(
            dotnet_tmp.path().join("services/api/Api.csproj"),
            "<Project/>",
        )
        .unwrap();
        let dotnet_catalog = SkillCatalog::discover(None, Some(dotnet_tmp.path()));
        let dotnet_idx = dotnet_catalog.format_skill_index();
        assert!(dotnet_idx.contains("csharp-dotnet-engineer"));
        assert!(!dotnet_idx.contains("swift-apple-engineer"));
        let dotnet_match = dotnet_catalog.auto_match("fix c# async handler", 2);
        assert!(dotnet_match
            .iter()
            .any(|s| s.name == "csharp-dotnet-engineer"));

        // Swift via *.xcodeproj directory glob
        let swift_tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(swift_tmp.path().join("MyApp.xcodeproj")).unwrap();
        let swift_catalog = SkillCatalog::discover(None, Some(swift_tmp.path()));
        let swift_idx = swift_catalog.format_skill_index();
        assert!(swift_idx.contains("swift-apple-engineer"));
        assert!(!swift_idx.contains("csharp-dotnet-engineer"));

        // C/C++ via CMakeLists.txt
        let cpp_tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            cpp_tmp.path().join("CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.20)\n",
        )
        .unwrap();
        let cpp_catalog = SkillCatalog::discover(None, Some(cpp_tmp.path()));
        let cpp_match = cpp_catalog.auto_match("debug c++ segfault in cmake build", 2);
        assert!(cpp_match.iter().any(|s| s.name == "cpp-systems-engineer"));

        // JVM / Kotlin via build.gradle.kts
        let jvm_tmp = tempfile::tempdir().unwrap();
        std::fs::write(jvm_tmp.path().join("build.gradle.kts"), "plugins {}\n").unwrap();
        let jvm_catalog = SkillCatalog::discover(None, Some(jvm_tmp.path()));
        let jvm_match = jvm_catalog.auto_match("update kotlin gradle coroutine tests", 2);
        assert!(jvm_match
            .iter()
            .any(|s| s.name == "jvm-kotlin-java-engineer"));
    }

    #[test]
    fn auto_match_with_stack_preserves_language_specialist_and_expanded_monorepo_manifests() {
        let tmp = tempfile::tempdir().unwrap();
        // Nested Tauri backend under apps/*/src-tauri and Go module under libs/*
        std::fs::create_dir_all(tmp.path().join("apps/desktop/src-tauri")).unwrap();
        std::fs::write(
            tmp.path().join("apps/desktop/src-tauri/Cargo.toml"),
            "[package]\nname = \"desktop\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("libs/net")).unwrap();
        std::fs::write(tmp.path().join("libs/net/go.mod"), "module example/net\n").unwrap();

        let catalog = SkillCatalog::discover(None, Some(tmp.path()));
        let idx = catalog.format_skill_index();
        assert!(idx.contains("rust-systems-engineer"));
        assert!(idx.contains("go-backend-engineer"));
        assert!(!idx.contains("python-backend-engineer"));

        // Multi-intent prompt hits 2 workflow skills (bug-hunter-debugger + performance-profiler)
        // plus rust-systems-engineer; auto_match_with_stack(2, 1, None) keeps all three.
        let matched =
            catalog.auto_match_with_stack("fix the slow rust performance bug", 2, 1, None);
        let names: Vec<&str> = matched.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"bug-hunter-debugger"), "names: {names:?}");
        assert!(names.contains(&"performance-profiler"), "names: {names:?}");
        assert!(names.contains(&"rust-systems-engineer"), "names: {names:?}");

        // Go keyword additions match go build / gofmt.
        let go_match =
            catalog.auto_match_with_stack("run go build and gofmt on libs/net", 2, 2, None);
        assert!(go_match.iter().any(|s| s.name == "go-backend-engineer"));

        // Polyglot prompt loads up to 2 language_stack playbooks alongside workflow playbooks.
        let polyglot = catalog.auto_match_with_stack(
            "fix the rust cargo bug and update go build in libs/net",
            2,
            2,
            None,
        );
        let polyglot_names: Vec<&str> = polyglot.iter().map(|s| s.name.as_str()).collect();
        assert!(
            polyglot_names.contains(&"rust-systems-engineer"),
            "polyglot_names: {polyglot_names:?}"
        );
        assert!(
            polyglot_names.contains(&"go-backend-engineer"),
            "polyglot_names: {polyglot_names:?}"
        );
        assert!(
            polyglot_names.contains(&"bug-hunter-debugger"),
            "polyglot_names: {polyglot_names:?}"
        );

        // Database & API contract playbooks auto-match cleanly alongside language stack.
        let db_match =
            catalog.auto_match_with_stack("fix the rust sqlite migration bug", 2, 1, None);
        let db_names: Vec<&str> = db_match.iter().map(|s| s.name.as_str()).collect();
        assert!(
            db_names.contains(&"database-sql-engineer"),
            "db_names: {db_names:?}"
        );
        assert!(
            db_names.contains(&"bug-hunter-debugger"),
            "db_names: {db_names:?}"
        );
        assert!(
            db_names.contains(&"rust-systems-engineer"),
            "db_names: {db_names:?}"
        );

        let api_match = catalog.auto_match_with_stack(
            "update the ipc request schema and endpoint payload",
            2,
            1,
            None,
        );
        assert!(api_match.iter().any(|s| s.name == "api-contract-engineer"));

        // shell-devops-engineer activates when an ops manifest (e.g. Dockerfile or scripts/) exists.
        std::fs::create_dir_all(tmp.path().join("scripts")).unwrap();
        let ops_catalog = SkillCatalog::discover(None, Some(tmp.path()));
        assert!(ops_catalog
            .format_skill_index()
            .contains("shell-devops-engineer"));

        // dependency-upgrader is active here (Cargo.toml / go.mod exist), but hidden in a manifest-free workspace.
        assert!(ops_catalog
            .format_skill_index()
            .contains("dependency-upgrader"));
        let empty_ws = tempfile::tempdir().unwrap();
        let empty_catalog = SkillCatalog::discover(None, Some(empty_ws.path()));
        assert!(!empty_catalog
            .format_skill_index()
            .contains("dependency-upgrader"));

        // Unscanned / None workspace_root also hides manifest-gated stack skills so Android/remote
        // workspaces do not flood the system prompt with all 8 language playbooks.
        let unscanned_catalog = SkillCatalog::discover(None, None);
        let unscanned_idx = unscanned_catalog.format_skill_index();
        assert!(unscanned_idx.contains("bug-hunter-debugger"));
        assert!(!unscanned_idx.contains("rust-systems-engineer"));
        assert!(!unscanned_idx.contains("python-backend-engineer"));
        assert!(!unscanned_idx.contains("dependency-upgrader"));
    }

    #[test]
    fn granular_permissions_filter_read_write_execute_delete_network_external() {
        let reg = ToolRegistry::with_builtins();

        // Every built-in tool must declare non-empty permissions consistent with `read_only`.
        for tool in reg.list_all() {
            assert!(
                !tool.permissions.is_empty(),
                "tool '{}' must declare at least one permission",
                tool.name
            );
            assert_eq!(
                tool.read_only,
                tool.is_read_only(),
                "tool '{}' read_only flag must match permissions {:?}",
                tool.name,
                tool.permissions
            );
        }

        // Strict Read-only explicit permission filter excludes mutating/exec tools.
        let strict_read = reg.tools_for_filter(&ToolFilter {
            read_only: false,
            allow_web_tools: false,
            allow_git_push: false,
            allow_delegation: true,
            allowed_permissions: Some(vec![ToolPermission::Read]),
        });
        assert!(strict_read.iter().any(|t| t.name == "file"));
        assert!(strict_read.iter().any(|t| t.name == "memories"));
        assert!(strict_read.iter().any(|t| t.name == "memory"));
        assert!(!strict_read.iter().any(|t| t.name == "git"));
        assert!(strict_read.iter().any(|t| t.name == "symphony_status"));
        assert!(!strict_read.iter().any(|t| t.name == "run_shell"));
        assert!(!strict_read.iter().any(|t| t.name == "manage_goal"));
        assert!(!strict_read.iter().any(|t| t.name == "web"));

        // Read + Write + Execute blocks Delete (`run_shell`) and Network (`web`).
        let no_delete = reg.tools_for_filter(&ToolFilter {
            read_only: false,
            allow_web_tools: false,
            allow_git_push: false,
            allow_delegation: true,
            allowed_permissions: Some(vec![
                ToolPermission::Read,
                ToolPermission::Write,
                ToolPermission::Execute,
            ]),
        });
        assert!(no_delete.iter().any(|t| t.name == "file"));
        assert!(!no_delete.iter().any(|t| t.name == "git"));
        assert!(!no_delete.iter().any(|t| t.name == "run_shell"));
        assert!(!no_delete.iter().any(|t| t.name == "web"));
    }

    #[test]
    fn min_model_tier_gates_skill_index_and_auto_match() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".symphony/skills/deep-architecture-audit"))
            .unwrap();
        std::fs::write(
            tmp.path()
                .join(".symphony/skills/deep-architecture-audit/SKILL.md"),
            "---\nname: deep-architecture-audit\ndescription: Large-model deep audit\nauto_match: [deep audit]\nmin_model_tier: large\n---\nDeep audit steps",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(None, Some(tmp.path()));

        // Small and Medium models do not see or auto-match a `large` skill.
        for tier in [ModelTier::Small, ModelTier::Medium] {
            let idx = catalog.format_skill_index_for_tier(Some(tier));
            assert!(!idx.contains("deep-architecture-audit"));
            let matched = catalog.auto_match_with_stack("run a deep audit", 2, 1, Some(tier));
            assert!(!matched.iter().any(|s| s.name == "deep-architecture-audit"));
        }

        // Large models (and unknown `None` tier) see and auto-match it.
        for tier in [Some(ModelTier::Large), None] {
            let idx = catalog.format_skill_index_for_tier(tier);
            assert!(idx.contains("deep-architecture-audit"));
            let matched = catalog.auto_match_with_stack("run a deep audit", 2, 1, tier);
            assert!(matched.iter().any(|s| s.name == "deep-architecture-audit"));
        }
    }

    #[test]
    fn disabled_builtin_skills_are_persisted_and_excluded_from_prompts_and_auto_match() {
        let tmp = tempfile::tempdir().unwrap();
        let global_dir = tmp.path().join("skills");

        // Initially enabled
        let initial = SkillCatalog::discover(Some(&global_dir), None);
        assert!(initial.get_enabled("bug-hunter-debugger").is_some());
        assert!(initial.format_skill_index().contains("bug-hunter-debugger"));

        // Disable a built-in playbook
        assert!(!set_skill_enabled(&global_dir, "bug-hunter-debugger", false).unwrap());
        let after_disable = SkillCatalog::discover(Some(&global_dir), None);
        let doc = after_disable.get("bug-hunter-debugger").unwrap();
        assert!(!doc.enabled);
        assert!(after_disable.get_enabled("bug-hunter-debugger").is_none());
        assert!(!after_disable
            .format_skill_index()
            .contains("bug-hunter-debugger"));
        let matched = after_disable.auto_match("fix this crash bug", 5);
        assert!(!matched.iter().any(|s| s.name == "bug-hunter-debugger"));
        assert!(after_disable
            .list_summaries()
            .iter()
            .any(|s| s.name == "bug-hunter-debugger" && !s.enabled));

        // Re-enable the built-in playbook
        assert!(set_skill_enabled(&global_dir, "bug-hunter-debugger", true).unwrap());
        let after_enable = SkillCatalog::discover(Some(&global_dir), None);
        assert!(after_enable.get_enabled("bug-hunter-debugger").is_some());
        assert!(after_enable
            .format_skill_index()
            .contains("bug-hunter-debugger"));
    }

    #[test]
    fn depth3_manifest_discovery_finds_nested_projects_and_skips_vendor_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        // Depth-3 nested project: packages/web/client/package.json
        std::fs::create_dir_all(tmp.path().join("packages/web/client")).unwrap();
        std::fs::write(tmp.path().join("packages/web/client/package.json"), "{}").unwrap();
        // Ignored vendor/build dirs must not activate unrelated language playbooks.
        std::fs::create_dir_all(tmp.path().join("third_party/llama")).unwrap();
        std::fs::write(
            tmp.path().join("third_party/llama/CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.20)\n",
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("target/debug")).unwrap();
        std::fs::write(tmp.path().join("target/debug/Cargo.toml"), "[package]\n").unwrap();
        std::fs::create_dir_all(tmp.path().join("node_modules/somepkg")).unwrap();
        std::fs::write(
            tmp.path().join("node_modules/somepkg/pyproject.toml"),
            "[project]\n",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(None, Some(tmp.path()));
        let idx = catalog.format_skill_index();
        assert!(idx.contains("typescript-js-engineer"));
        assert!(!idx.contains("cpp-systems-engineer"));
        assert!(!idx.contains("rust-systems-engineer"));
        assert!(!idx.contains("python-backend-engineer"));
    }

    #[test]
    fn file_extension_matching_and_single_language_fallback_work_cleanly() {
        // Single-language Rust workspace
        let rust_tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            rust_tmp.path().join("Cargo.toml"),
            "[package]\nname = \"solo\"\n",
        )
        .unwrap();
        let rust_catalog = SkillCatalog::discover(None, Some(rust_tmp.path()));

        // Workflow match without explicit "rust" keyword falls back to the sole workspace stack.
        let implicit =
            rust_catalog.auto_match_with_stack("add a unit test for the parser", 2, 2, None);
        let implicit_names: Vec<&str> = implicit.iter().map(|s| s.name.as_str()).collect();
        assert!(
            implicit_names.contains(&"tdd-and-testing"),
            "names: {implicit_names:?}"
        );
        assert!(
            implicit_names.contains(&"rust-systems-engineer"),
            "single-language workspace should fall back to rust-systems-engineer: {implicit_names:?}"
        );

        // Non-coding / unmatched prompt should NOT trigger the fallback.
        let unmatched = rust_catalog.auto_match_with_stack("hello there", 2, 2, None);
        assert!(unmatched.is_empty(), "unexpected matches: {unmatched:?}");

        // Docs/planning workflows in a single-language repo should NOT pull in the stack playbook.
        let docs_only = rust_catalog.auto_match_with_stack(
            "update docs and readme for this project",
            2,
            2,
            None,
        );
        let docs_names: Vec<&str> = docs_only.iter().map(|s| s.name.as_str()).collect();
        assert!(docs_names.contains(&"api-docs-writer"), "{docs_names:?}");
        assert!(
            !docs_names.contains(&"rust-systems-engineer"),
            "docs workflow should not trigger single-language stack fallback: {docs_names:?}"
        );

        // max_total caps combined workflow + stack selections cleanly.
        let capped = rust_catalog.auto_match_with_budget_excluding(
            "fix the rust performance bug",
            1,
            1,
            1,
            None,
            &[],
        );
        assert_eq!(capped.len(), 1);

        // Informational question about error handling should not pull in bug-hunter-debugger.
        let info_q = rust_catalog.auto_match_with_stack(
            "how does error handling work in this repo?",
            2,
            1,
            None,
        );
        let info_names: Vec<&str> = info_q.iter().map(|s| s.name.as_str()).collect();
        assert!(info_names.contains(&"codebase-explorer"));
        assert!(
            !info_names.contains(&"bug-hunter-debugger"),
            "informational question should not match bug-hunter-debugger: {info_names:?}"
        );

        // Polyglot workspace (Rust + TS): no blind fallback, but file extensions pick the right stack.
        let poly_tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            poly_tmp.path().join("Cargo.toml"),
            "[package]\nname = \"poly\"\n",
        )
        .unwrap();
        std::fs::write(poly_tmp.path().join("package.json"), "{}").unwrap();
        let poly_catalog = SkillCatalog::discover(None, Some(poly_tmp.path()));

        let poly_generic =
            poly_catalog.auto_match_with_stack("add a unit test for the parser", 2, 2, None);
        let poly_generic_names: Vec<&str> = poly_generic.iter().map(|s| s.name.as_str()).collect();
        assert!(poly_generic_names.contains(&"tdd-and-testing"));
        assert!(!poly_generic_names.contains(&"rust-systems-engineer"));
        assert!(!poly_generic_names.contains(&"typescript-js-engineer"));

        let rs_ext = poly_catalog.auto_match_with_stack(
            "refactor supervisor.rs:42 to simplify lock handling",
            2,
            2,
            None,
        );
        let rs_names: Vec<&str> = rs_ext.iter().map(|s| s.name.as_str()).collect();
        assert!(rs_names.contains(&"rust-systems-engineer"), "{rs_names:?}");
        assert!(!rs_names.contains(&"typescript-js-engineer"));

        let tsx_ext = poly_catalog.auto_match_with_stack(
            "clean up `SkillsView.tsx` state updates",
            2,
            2,
            None,
        );
        let tsx_names: Vec<&str> = tsx_ext.iter().map(|s| s.name.as_str()).collect();
        assert!(
            tsx_names.contains(&"typescript-js-engineer"),
            "{tsx_names:?}"
        );
        assert!(!tsx_names.contains(&"rust-systems-engineer"));

        // URL path segment like https://example.rs/docs should not false-match `.rs`.
        let url_only = poly_catalog.auto_match_with_stack(
            "check https://example.rs/docs for details",
            2,
            2,
            None,
        );
        assert!(!url_only.iter().any(|s| s.name == "rust-systems-engineer"));
    }

    #[test]
    fn parse_skill_markdown_supports_multiline_yaml_lists_and_scalars() {
        let raw = r#"---
name: custom-yaml-skill
description: >
  Multi-line folded description
  for a custom playbook.
domain: custom
tools:
  - read_file
  - "edit_file"
auto_match:
  - custom workflow
  - '.xyz'
detect_files:
  - custom.toml
min_model_tier: medium
---
# Custom Playbook
1. Follow the steps.
"#;
        let doc = parse_skill_markdown(raw, SkillScope::Workspace, None).unwrap();
        assert_eq!(doc.name, "custom-yaml-skill");
        assert_eq!(
            doc.description,
            "Multi-line folded description for a custom playbook."
        );
        assert_eq!(doc.domain, "custom");
        assert_eq!(doc.recommended_tools, vec!["read_file", "edit_file"]);
        assert_eq!(doc.auto_match, vec!["custom workflow", ".xyz"]);
        assert_eq!(doc.detect_files, vec!["custom.toml"]);
        assert_eq!(doc.min_model_tier, Some(ModelTier::Medium));
        assert!(doc.instructions.contains("Follow the steps."));
    }

    #[test]
    fn custom_skill_save_delete_and_frontmatter_edge_cases() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("skills");

        // Reject unsanitized frontmatter name so we never write an undeletable skill.
        let bad_fm = "---\nname: BadName\ndescription: Invalid\n---\nBody\n";
        assert!(save_custom_skill(&dir, "bad-name", bad_fm).is_err());

        // UTF-8 BOM, quoted commas in inline lists, and horizontal rule `----` in body.
        let bom_raw = "\u{feff}---\nname: bom-skill\ndescription: BOM test\nauto_match: [\"foo, bar\", baz]\n---\n# Title\n----\nBody line\n";
        let doc = parse_skill_markdown(bom_raw, SkillScope::Global, None).unwrap();
        assert_eq!(doc.name, "bom-skill");
        assert_eq!(doc.auto_match, vec!["foo, bar", "baz"]);
        assert!(doc.instructions.contains("----"));

        // Loose .md file can be discovered and deleted cleanly.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("loose-skill.md"),
            "---\nname: loose-skill\ndescription: Loose file\n---\nDo the thing.\n",
        )
        .unwrap();
        let cat = SkillCatalog::discover(Some(&dir), None);
        assert!(cat.get("loose-skill").is_some());
        assert!(delete_custom_skill(&dir, "loose-skill").unwrap());
        assert!(!dir.join("loose-skill.md").exists());
    }

    #[test]
    fn disabled_builtin_tools_persist_and_filter_out_of_agent_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let global_dir = tmp.path().join("global_skills");

        assert!(is_builtin_tool_name("run_shell"));
        assert!(!is_builtin_tool_name("nonexistent_tool"));
        assert!(!is_builtin_tool_name("mcp__demo__ping"));

        // Reject unknown or MCP tool names.
        assert!(set_tool_enabled(&global_dir, "nonexistent_tool", false).is_err());
        assert!(set_tool_enabled(&global_dir, "mcp__demo__ping", false).is_err());

        // Disable run_shell and verify persistence + filtering.
        assert!(!set_tool_enabled(&global_dir, "run_shell", false).unwrap());
        let disabled = load_disabled_tools(&global_dir);
        assert!(disabled.contains("run_shell"));

        let reg = ToolRegistry::with_builtins_and_disabled(&disabled);
        assert!(!reg.get("run_shell").unwrap().enabled);
        assert!(reg.get("file").unwrap().enabled);

        let agent_tools = reg.tools_for_mode(false);
        assert!(!agent_tools.iter().any(|t| t.name == "run_shell"));
        assert!(agent_tools.iter().any(|t| t.name == "file"));

        // Re-enable run_shell and verify it returns to agent tools.
        assert!(set_tool_enabled(&global_dir, "run_shell", true).unwrap());
        let disabled_after = load_disabled_tools(&global_dir);
        assert!(!disabled_after.contains("run_shell"));
        let reg_after = ToolRegistry::with_builtins_and_disabled(&disabled_after);
        assert!(reg_after.get("run_shell").unwrap().enabled);
        let agent_tools_after = reg_after.tools_for_mode(false);
        assert!(agent_tools_after.iter().any(|t| t.name == "run_shell"));
    }

    #[test]
    fn normalize_legacy_tool_call_handles_memory_and_memories_mixups() {
        use serde_json::json;

        // Plural/singular mixups (aligned with files/file: list/find/grep + read/write/edit/delete/move/copy)
        let (n, a) = normalize_legacy_tool_call("memory", &json!({"action": "list"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "list");

        let (n, a) =
            normalize_legacy_tool_call("memory", &json!({"action": "search", "query": "auth"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "grep");

        let (n, a) =
            normalize_legacy_tool_call("memories", &json!({"action": "find", "pattern": "arch"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "find");

        let (n, a) =
            normalize_legacy_tool_call("memories", &json!({"action": "grep", "query": "token"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "grep");

        let (n, a) =
            normalize_legacy_tool_call("memories", &json!({"action": "read", "key": "arch"}));
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "read");
        assert_eq!(a["path"], "arch");

        let (n, a) = normalize_legacy_tool_call(
            "memories",
            &json!({"action": "write", "key": "arch", "content": "notes"}),
        );
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "write");
        assert_eq!(a["path"], "arch");

        // Legacy action aliases: save -> write, mv -> move, cp -> copy, recall -> read/grep/find/list
        let (n, a) = normalize_legacy_tool_call(
            "memory",
            &json!({"action": "save", "key": "k", "content": "v"}),
        );
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "write");
        assert_eq!(a["path"], "k");

        let (n, a) = normalize_legacy_tool_call(
            "memory",
            &json!({"action": "cp", "key": "plans/a.md", "to": "plans/b.md"}),
        );
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "copy");
        assert_eq!(a["path"], "plans/a.md");
        assert_eq!(a["dest_path"], "plans/b.md");

        let (n, a) =
            normalize_legacy_tool_call("memory", &json!({"action": "recall", "key": "arch"}));
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "read");
        assert_eq!(a["path"], "arch");

        let (n, a) =
            normalize_legacy_tool_call("memory", &json!({"action": "recall", "query": "arch"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "grep");

        let (n, a) = normalize_legacy_tool_call("memory", &json!({"action": "recall"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "list");

        // Omitted action on memories infers list vs find vs grep (mirroring files)
        let (n, a) = normalize_legacy_tool_call("memories", &json!({}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "list");

        let (n, a) = normalize_legacy_tool_call("memories", &json!({"pattern": "*.html"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "find");

        let (n, a) = normalize_legacy_tool_call("memories", &json!({"query": "ci"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "grep");

        // Legacy standalone tool names
        let (n, a) = normalize_legacy_tool_call("recall_memory", &json!({"key": "k"}));
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "read");
        assert_eq!(a["path"], "k");

        let (n, a) =
            normalize_legacy_tool_call("save_memory", &json!({"key": "k", "content": "v"}));
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "write");
        assert_eq!(a["path"], "k");

        let (n, a) = normalize_legacy_tool_call("delete_memory", &json!({"key": "k"}));
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "delete");
        assert_eq!(a["path"], "k");

        let (n, a) = normalize_legacy_tool_call("list_memories", &json!({}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "list");

        let (n, a) = normalize_legacy_tool_call("find_memories", &json!({"pattern": "plans/*"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "find");

        let (n, a) = normalize_legacy_tool_call("search_memories", &json!({"query": "k"}));
        assert_eq!(n, "memories");
        assert_eq!(a["action"], "grep");

        let (n, a) = normalize_legacy_tool_call(
            "copy_memory",
            &json!({"path": "plans/a.md", "dest_path": "plans/b.md"}),
        );
        assert_eq!(n, "memory");
        assert_eq!(a["action"], "copy");
        assert_eq!(a["path"], "plans/a.md");
        assert_eq!(a["dest_path"], "plans/b.md");
    }
}
