//! `symphony-skills` — Unified agent Tool Registry, 3-tier `SKILL.md` playbook loader,
//! 18 built-in engineering playbooks, and persistent MCP client integration.

pub mod builtin_skills;
pub mod loader;
pub mod mcp;
pub mod registry;

pub use builtin_skills::embedded_builtin_skills;
pub use loader::{
    default_global_skills_dir, delete_custom_skill, parse_skill_markdown, save_custom_skill,
    SkillCatalog, SkillDocument, SkillScope, SkillSummary,
};
pub use mcp::{McpClientManager, McpServerConfig, McpServerStatus, McpTransport};
pub use registry::{ToolCategory, ToolDefinition, ToolFilter, ToolRegistry};

#[cfg(test)]
mod tests {
    use super::*;
    use symphony_core::domain::AgentRole;

    #[test]
    fn discovers_all_18_builtin_skills_and_respects_workspace_override_and_manifests() {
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
        assert_eq!(catalog.list().len(), 18);

        let overridden = catalog.get("bug-hunter-debugger").unwrap();
        assert_eq!(overridden.scope, SkillScope::Workspace);
        assert_eq!(overridden.description, "Custom repo debugger");

        // Manifest detection: Rust skill active, Python/Go skills hidden for this Cargo-only workspace.
        let index = catalog.format_skill_index_for_role(AgentRole::Coder);
        assert!(index.contains("rust-systems-engineer"));
        assert!(!index.contains("python-backend-engineer"));
        assert!(!index.contains("go-backend-engineer"));

        // Word-boundary auto_match: "specific" / "build" / "require" must not false-match short keywords.
        let no_false = catalog.auto_match("explain this specific requirement", AgentRole::Coder, 3);
        assert!(no_false.is_empty(), "unexpected matches: {:?}", no_false.iter().map(|s| &s.name).collect::<Vec<_>>());

        let matched = catalog.auto_match("Please fix this rust clippy bug", AgentRole::Coder, 3);
        assert!(!matched.is_empty());
        assert!(matched
            .iter()
            .any(|s| s.name == "rust-systems-engineer" || s.name == "bug-hunter-debugger"));
    }

    #[test]
    fn registry_scopes_tools_by_role_filter_and_formats_openai_and_xml() {
        let reg = ToolRegistry::with_builtins();
        assert!(reg.get("apply_patch").is_none());
        assert!(reg.get("move_file").is_some());
        assert!(reg.get("git_show").is_some());
        assert!(reg.get("delete_memory").is_some());

        let researcher_tools = reg.tools_for_role(AgentRole::Researcher, true);
        assert!(researcher_tools.iter().all(|t| t.read_only));
        assert!(researcher_tools.iter().any(|t| t.name == "grep_search"));
        assert!(researcher_tools.iter().any(|t| t.name == "git_show"));
        assert!(!researcher_tools.iter().any(|t| t.name == "edit_file"));
        // run_tests & run_linter are no longer marked read_only (prevents Plan mode shell execution).
        assert!(!researcher_tools.iter().any(|t| t.name == "run_tests"));
        assert!(!researcher_tools.iter().any(|t| t.name == "run_linter"));
        // Web tools are hidden by default.
        assert!(!researcher_tools.iter().any(|t| t.name == "web_search"));

        let coder_tools = reg.tools_for_role(AgentRole::Coder, false);
        assert!(coder_tools.iter().any(|t| t.name == "edit_file"));
        assert!(coder_tools.iter().any(|t| t.name == "run_tests"));
        assert!(!coder_tools.iter().any(|t| t.name == "git_push"));
        assert!(!coder_tools.iter().any(|t| t.name == "create_pull_request"));

        let opted_in = reg.tools_for_filter(&ToolFilter {
            role: Some(AgentRole::Coder),
            read_only: false,
            allow_web_tools: true,
            allow_git_push: true,
            allow_delegation: false,
            preferred_tools: None,
        });
        assert!(opted_in.iter().any(|t| t.name == "web_search"));
        assert!(opted_in.iter().any(|t| t.name == "git_push"));
        assert!(!opted_in.iter().any(|t| t.name == "delegate_subtasks"));
        assert!(!opted_in.iter().any(|t| t.name == "get_mesh_status"));
        assert!(!opted_in.iter().any(|t| t.name == "get_goal_status"));
        assert!(!opted_in.iter().any(|t| t.name == "get_workspace_context"));
        assert!(!opted_in.iter().any(|t| t.name == "revise_coding_goal"));
        assert!(!opted_in.iter().any(|t| t.name == "run_queued_goals"));

        // Plan/read-only mode with delegation enabled exposes read-only context tools, not mutating goal lifecycle tools.
        assert!(researcher_tools.iter().any(|t| t.name == "get_mesh_status"));
        assert!(researcher_tools.iter().any(|t| t.name == "get_goal_status"));
        assert!(researcher_tools.iter().any(|t| t.name == "get_workspace_context"));
        assert!(researcher_tools.iter().any(|t| t.name == "delegate_subtasks"));
        assert!(!researcher_tools.iter().any(|t| t.name == "escalate_to_coding_goal"));
        assert!(!researcher_tools.iter().any(|t| t.name == "revise_coding_goal"));
        assert!(!researcher_tools.iter().any(|t| t.name == "run_queued_goals"));

        // Agent mode exposes all Tier 1 + Tier 2 orchestration tools.
        assert!(coder_tools.iter().any(|t| t.name == "get_mesh_status"));
        assert!(coder_tools.iter().any(|t| t.name == "get_goal_status"));
        assert!(coder_tools.iter().any(|t| t.name == "get_workspace_context"));
        assert!(coder_tools.iter().any(|t| t.name == "revise_coding_goal"));
        assert!(coder_tools.iter().any(|t| t.name == "run_queued_goals"));

        let openai_json = ToolRegistry::to_openai_tools_json(&coder_tools);
        assert_eq!(openai_json.len(), coder_tools.len());
        assert_eq!(openai_json[0]["type"], "function");

        let xml_prompt = ToolRegistry::to_xml_tool_instructions(&researcher_tools);
        assert!(xml_prompt.contains("<tool_call name="));
        assert!(xml_prompt.contains("grep_search"));
    }
}
