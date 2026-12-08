//! `symphony-skills` — Unified agent Tool Registry, 3-tier `SKILL.md` playbook loader,
//! 16 built-in engineering playbooks, and MCP client integration.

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
pub use registry::{ToolCategory, ToolDefinition, ToolRegistry};

#[cfg(test)]
mod tests {
    use super::*;
    use symphony_core::domain::AgentRole;

    #[test]
    fn discovers_all_16_builtin_skills_and_respects_workspace_override() {
        let tmp = tempfile::tempdir().unwrap();
        let global_dir = tmp.path().join("global_skills");
        let ws_root = tmp.path().join("workspace");
        std::fs::create_dir_all(ws_root.join(".symphony/skills/bug-hunter-debugger")).unwrap();
        std::fs::write(
            ws_root.join(".symphony/skills/bug-hunter-debugger/SKILL.md"),
            "---\nname: bug-hunter-debugger\ndescription: Custom repo debugger\nroles: [coder]\nauto_match: [bug]\n---\nCustom body",
        )
        .unwrap();

        let catalog = SkillCatalog::discover(Some(&global_dir), Some(&ws_root));
        assert_eq!(catalog.list().len(), 16);

        let overridden = catalog.get("bug-hunter-debugger").unwrap();
        assert_eq!(overridden.scope, SkillScope::Workspace);
        assert_eq!(overridden.description, "Custom repo debugger");

        let matched = catalog.auto_match("Please fix this rust clippy bug", AgentRole::Coder, 3);
        assert!(!matched.is_empty());
        assert!(matched.iter().any(|s| s.name == "rust-systems-engineer" || s.name == "bug-hunter-debugger"));
    }

    #[test]
    fn registry_scopes_tools_by_role_and_formats_openai_and_xml() {
        let reg = ToolRegistry::with_builtins();
        assert!(reg.list_all().len() >= 24);

        let researcher_tools = reg.tools_for_role(AgentRole::Researcher, true);
        assert!(researcher_tools.iter().all(|t| t.read_only));
        assert!(researcher_tools.iter().any(|t| t.name == "grep_search"));
        assert!(!researcher_tools.iter().any(|t| t.name == "edit_file"));

        let coder_tools = reg.tools_for_role(AgentRole::Coder, false);
        assert!(coder_tools.iter().any(|t| t.name == "edit_file"));
        assert!(coder_tools.iter().any(|t| t.name == "run_tests"));

        let openai_json = ToolRegistry::to_openai_tools_json(&coder_tools);
        assert_eq!(openai_json.len(), coder_tools.len());
        assert_eq!(openai_json[0]["type"], "function");

        let xml_prompt = ToolRegistry::to_xml_tool_instructions(&researcher_tools);
        assert!(xml_prompt.contains("<tool_call name="));
        assert!(xml_prompt.contains("grep_search"));
    }
}
