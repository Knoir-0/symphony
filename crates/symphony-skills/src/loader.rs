use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use symphony_core::domain::{AgentRole, ModelTier};
use symphony_core::{Result, SymphonyError};

use crate::builtin_skills::embedded_builtin_skills;

const DISABLED_SKILLS_FILE: &str = "disabled.json";

fn default_true() -> bool {
    true
}

/// Discovery tier from which a `SKILL.md` playbook was loaded (precedence: `Workspace > Global > Builtin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillScope {
    Builtin,
    Global,
    Workspace,
}

/// Parsed `SKILL.md` playbook containing frontmatter metadata and procedural markdown instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDocument {
    pub name: String,
    pub description: String,
    pub scope: SkillScope,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub roles: Vec<AgentRole>,
    #[serde(default)]
    pub recommended_tools: Vec<String>,
    #[serde(default)]
    pub auto_match: Vec<String>,
    /// Optional workspace manifest files or extension globs (e.g. `Cargo.toml`, `package.json`, `*.csproj`).
    /// When non-empty and a workspace root is known, this skill is only active if at least one
    /// listed file exists at the workspace root or one level down in common monorepo subdirs
    /// (`apps/`, `packages/`, `crates/`, `services/`, `backend/`, `frontend/`).
    #[serde(default)]
    pub detect_files: Vec<String>,
    #[serde(default)]
    pub min_model_tier: Option<ModelTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub instructions: String,
}

/// Compact metadata view used for progressive disclosure in agent system prompts and UI lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub scope: SkillScope,
    pub domain: String,
    pub roles: Vec<AgentRole>,
    pub recommended_tools: Vec<String>,
    pub auto_match: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl From<&SkillDocument> for SkillSummary {
    fn from(doc: &SkillDocument) -> Self {
        Self {
            name: doc.name.clone(),
            description: doc.description.clone(),
            scope: doc.scope,
            domain: doc.domain.clone(),
            roles: doc.roles.clone(),
            recommended_tools: doc.recommended_tools.clone(),
            auto_match: doc.auto_match.clone(),
            enabled: doc.enabled,
        }
    }
}

/// Layered catalog of discovered `SKILL.md` playbooks across Builtin, Global, and Workspace scopes.
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    skills: BTreeMap<String, SkillDocument>,
    workspace_root: Option<PathBuf>,
}

impl SkillCatalog {
    /// Loads built-in skills, then overlays global (`<global_dir>/<name>/SKILL.md`) and
    /// optional workspace (`<workspace_root>/.symphony/skills/<name>/SKILL.md`) skills.
    pub fn discover(global_skills_dir: Option<&Path>, workspace_root: Option<&Path>) -> Self {
        let mut catalog = Self {
            skills: BTreeMap::new(),
            workspace_root: workspace_root.map(Path::to_path_buf),
        };

        // 1. Built-in embedded skills
        for (name, raw) in embedded_builtin_skills() {
            if let Ok(doc) = parse_skill_markdown(raw, SkillScope::Builtin, None) {
                catalog.skills.insert(doc.name.clone(), doc);
            } else {
                tracing::warn!(skill = name, "failed parsing embedded builtin SKILL.md");
            }
        }

        // 2. Global user skills (`~/.symphony/skills/<name>/SKILL.md`)
        if let Some(gdir) = global_skills_dir {
            catalog.load_dir(gdir, SkillScope::Global);
        }

        // 3. Workspace repo skills (`<repo>/.symphony/skills/<name>/SKILL.md`)
        if let Some(ws_root) = workspace_root {
            let ws_skills = ws_root.join(".symphony").join("skills");
            catalog.load_dir(&ws_skills, SkillScope::Workspace);
        }

        // 4. Apply user-persisted disabled skill flags (`<global_dir>/disabled.json`)
        if let Some(gdir) = global_skills_dir {
            let disabled = load_disabled_skills(gdir);
            if !disabled.is_empty() {
                for (name, doc) in &mut catalog.skills {
                    if disabled.contains(name) {
                        doc.enabled = false;
                    }
                }
            }
        }

        catalog
    }

    fn load_dir(&mut self, dir: &Path, scope: SkillScope) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let skill_file = if path.is_dir() {
                path.join("SKILL.md")
            } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
                path
            } else {
                continue;
            };
            if !skill_file.is_file() {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&skill_file) {
                if let Ok(doc) =
                    parse_skill_markdown(&raw, scope, Some(skill_file.display().to_string()))
                {
                    self.skills.insert(doc.name.clone(), doc);
                }
            }
        }
    }

    pub fn list(&self) -> Vec<SkillDocument> {
        self.skills.values().cloned().collect()
    }

    pub fn list_summaries(&self) -> Vec<SkillSummary> {
        self.skills.values().map(SkillSummary::from).collect()
    }

    pub fn get(&self, name: &str) -> Option<&SkillDocument> {
        self.skills.get(name.trim())
    }

    /// Returns the skill document only if it exists and is currently enabled.
    pub fn get_enabled(&self, name: &str) -> Option<&SkillDocument> {
        self.get(name).filter(|doc| doc.enabled)
    }

    /// Returns `true` if `skill` is applicable to the current workspace (honoring `detect_files`
    /// manifest detection when a workspace root is known).
    pub fn matches_workspace(&self, skill: &SkillDocument) -> bool {
        if skill.detect_files.is_empty() {
            return true;
        }
        let Some(ws_root) = &self.workspace_root else {
            return true;
        };
        if !ws_root.is_dir() {
            return true;
        }
        skill.detect_files.iter().any(|rel| {
            if rel == ".git" && ws_root.ancestors().any(|a| a.join(".git").exists()) {
                return true;
            }
            if dir_matches_manifest(ws_root, rel) {
                return true;
            }
            // Also check one level down inside common monorepo subdirs (and Tauri backends under `apps/*/src-tauri`).
            for sub in [
                "apps", "packages", "crates", "services", "backend", "frontend", "libs", "cmd",
                "mobile", "ios", "android",
            ] {
                let sub_dir = ws_root.join(sub);
                if let Ok(entries) = std::fs::read_dir(sub_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if !path.is_dir() {
                            continue;
                        }
                        if dir_matches_manifest(&path, rel) {
                            return true;
                        }
                        if sub == "apps" {
                            let tauri_dir = path.join("src-tauri");
                            if tauri_dir.is_dir() && dir_matches_manifest(&tauri_dir, rel) {
                                return true;
                            }
                        }
                    }
                }
            }
            false
        })
    }

    /// Returns `true` if `skill`'s `min_model_tier` requirement is satisfied by `model_tier`.
    /// When either `skill.min_model_tier` or `model_tier` is `None`, returns `true`.
    pub fn matches_model_tier(skill: &SkillDocument, model_tier: Option<ModelTier>) -> bool {
        match (skill.min_model_tier, model_tier) {
            (Some(min_tier), Some(active_tier)) => active_tier >= min_tier,
            _ => true,
        }
    }

    /// Automatically selects up to `limit` high-confidence skills whose `auto_match` keywords
    /// appear at word boundaries in `goal_text` and match `role` + workspace manifests.
    ///
    /// Scoring prefers multi-word phrases over single-word matches, deduplicates shorter keywords
    /// subsumed by a longer matched phrase in the same skill, and breaks ties by specificity
    /// (multi-word match count, longest matched keyword), scope precedence (`Workspace > Global > Builtin`),
    /// and finally skill name.
    pub fn auto_match(&self, goal_text: &str, role: AgentRole, limit: usize) -> Vec<SkillDocument> {
        self.score_auto_match(goal_text, role, None)
            .into_iter()
            .take(limit)
            .cloned()
            .collect()
    }

    /// Selects up to `max_workflow` non-stack skills plus up to `max_stack` `language_stack` skills,
    /// preserving overall relevance order so multi-intent prompts do not drop the workspace's
    /// matching language specialist, and filtering out skills whose `min_model_tier` exceeds `model_tier`.
    pub fn auto_match_with_stack(
        &self,
        goal_text: &str,
        role: AgentRole,
        max_workflow: usize,
        max_stack: usize,
        model_tier: Option<ModelTier>,
    ) -> Vec<SkillDocument> {
        self.auto_match_with_stack_excluding(
            goal_text,
            role,
            max_workflow,
            max_stack,
            model_tier,
            &[],
        )
    }

    /// Like [`Self::auto_match_with_stack`], but excludes skills listed in `excluded_names`
    /// before filling the `max_workflow` / `max_stack` slots.
    pub fn auto_match_with_stack_excluding(
        &self,
        goal_text: &str,
        role: AgentRole,
        max_workflow: usize,
        max_stack: usize,
        model_tier: Option<ModelTier>,
        excluded_names: &[&str],
    ) -> Vec<SkillDocument> {
        let mut selected = Vec::with_capacity(max_workflow + max_stack);
        let mut workflow_count = 0usize;
        let mut stack_count = 0usize;
        for doc in self.score_auto_match(goal_text, role, model_tier) {
            if excluded_names.contains(&doc.name.as_str()) {
                continue;
            }
            if doc.domain == "language_stack" {
                if stack_count < max_stack {
                    selected.push(doc.clone());
                    stack_count += 1;
                }
            } else if workflow_count < max_workflow {
                selected.push(doc.clone());
                workflow_count += 1;
            }
            if workflow_count >= max_workflow && stack_count >= max_stack {
                break;
            }
        }
        selected
    }

    fn score_auto_match(
        &self,
        goal_text: &str,
        role: AgentRole,
        model_tier: Option<ModelTier>,
    ) -> Vec<&SkillDocument> {
        let lower = goal_text.to_ascii_lowercase();
        let mut scored: Vec<(&SkillDocument, usize, usize, usize)> = self
            .skills
            .values()
            .filter(|s| s.enabled)
            .filter(|s| s.roles.is_empty() || s.roles.contains(&role))
            .filter(|s| self.matches_workspace(s))
            .filter(|s| Self::matches_model_tier(s, model_tier))
            .filter_map(|s| {
                let matched_kws: Vec<String> = s
                    .auto_match
                    .iter()
                    .map(|kw| kw.trim().to_ascii_lowercase())
                    .filter(|k| !k.is_empty() && matches_keyword_phrase(&lower, k))
                    .collect();
                if matched_kws.is_empty() {
                    return None;
                }
                // Avoid double-counting a shorter keyword that is already part of a longer matched
                // phrase in the same skill (e.g. "error" subsumed by "compile error").
                let distinct: Vec<&str> = matched_kws
                    .iter()
                    .filter(|k| {
                        !matched_kws
                            .iter()
                            .any(|other| other.len() > k.len() && contains_word_phrase(other, k))
                    })
                    .map(String::as_str)
                    .collect();

                let mut score = 0usize;
                let mut phrase_hits = 0usize;
                let mut max_kw_len = 0usize;
                for kw in distinct {
                    if kw.contains(char::is_whitespace) {
                        score += 3;
                        phrase_hits += 1;
                    } else {
                        score += 2;
                    }
                    max_kw_len = max_kw_len.max(kw.len());
                }
                Some((s, score, phrase_hits, max_kw_len))
            })
            .collect();

        scored.sort_by(|(a, sa, pa, la), (b, sb, pb, lb)| {
            sb.cmp(sa)
                .then_with(|| pb.cmp(pa))
                .then_with(|| lb.cmp(la))
                .then_with(|| scope_priority(b.scope).cmp(&scope_priority(a.scope)))
                .then_with(|| a.name.cmp(&b.name))
        });
        scored.into_iter().map(|(doc, _, _, _)| doc).collect()
    }

    /// Formats a compact, progressive-disclosure skill index for an agent's system prompt,
    /// filtering out language/stack skills that do not match the workspace's detected manifests.
    pub fn format_skill_index_for_role(&self, role: AgentRole) -> String {
        self.format_skill_index_for_role_and_tier(role, None)
    }

    /// Formats a compact, progressive-disclosure skill index for an agent's system prompt,
    /// filtering by role, workspace manifests, and optional active `model_tier`.
    pub fn format_skill_index_for_role_and_tier(
        &self,
        role: AgentRole,
        model_tier: Option<ModelTier>,
    ) -> String {
        self.format_skill_index_for_role_and_tier_excluding(role, model_tier, &[])
    }

    /// Like [`Self::format_skill_index_for_role_and_tier`], omitting any skill whose name appears
    /// in `excluded_names`.
    pub fn format_skill_index_for_role_and_tier_excluding(
        &self,
        role: AgentRole,
        model_tier: Option<ModelTier>,
        excluded_names: &[&str],
    ) -> String {
        let mut lines = Vec::new();
        for s in self.skills.values() {
            if s.enabled
                && !excluded_names.contains(&s.name.as_str())
                && (s.roles.is_empty() || s.roles.contains(&role))
                && self.matches_workspace(s)
                && Self::matches_model_tier(s, model_tier)
            {
                lines.push(format!("- `{}`: {}", s.name, s.description));
            }
        }
        if lines.is_empty() {
            return String::new();
        }
        format!(
            "Available Skills (call `load_skill` with the exact name before following a specialized workflow):\n{}",
            lines.join("\n")
        )
    }
}

/// Writes a custom `SKILL.md` file into `base_dir/<name>/SKILL.md` after validating `name`.
pub fn save_custom_skill(
    base_dir: &Path,
    name: &str,
    markdown_content: &str,
) -> Result<SkillDocument> {
    let clean = sanitize_skill_name(name)?;
    let mut doc = parse_skill_markdown(markdown_content, SkillScope::Global, None)?;
    // Keep directory name and parsed frontmatter name aligned so deletion always finds the folder.
    let dir_name = sanitize_skill_name(&doc.name).unwrap_or(clean);
    doc.name = dir_name.clone();
    let dir = base_dir.join(&dir_name);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    std::fs::write(&path, markdown_content)?;
    doc.source_path = Some(path.display().to_string());
    Ok(doc)
}

/// Deletes a custom `SKILL.md` directory from `base_dir/<name>`.
pub fn delete_custom_skill(base_dir: &Path, name: &str) -> Result<bool> {
    let clean = sanitize_skill_name(name)?;
    let dir = base_dir.join(&clean);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn default_global_skills_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("skills")
}

/// Reads the set of disabled skill names from `<base_dir>/disabled.json`.
/// Returns an empty set if the file does not exist or cannot be parsed.
pub fn load_disabled_skills(base_dir: &Path) -> BTreeSet<String> {
    let path = base_dir.join(DISABLED_SKILLS_FILE);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    match serde_json::from_str::<Vec<String>>(&raw) {
        Ok(names) => names
            .into_iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect(),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "failed parsing disabled skills list");
            BTreeSet::new()
        }
    }
}

/// Persists the enabled/disabled state of a named skill (built-in, global, or workspace)
/// in `<base_dir>/disabled.json`. Returns the normalized enabled state.
pub fn set_skill_enabled(base_dir: &Path, name: &str, enabled: bool) -> Result<bool> {
    let clean = sanitize_skill_name(name)?;
    let mut disabled = load_disabled_skills(base_dir);
    if enabled {
        disabled.remove(&clean);
    } else {
        disabled.insert(clean);
    }
    std::fs::create_dir_all(base_dir)?;
    let path = base_dir.join(DISABLED_SKILLS_FILE);
    let ordered: Vec<&String> = disabled.iter().collect();
    let json = serde_json::to_string_pretty(&ordered)?;
    std::fs::write(&path, json)?;
    Ok(enabled)
}

fn sanitize_skill_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(SymphonyError::Validation(
            "skill name must be 1..=64 characters".into(),
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(SymphonyError::Validation(
            "skill name must contain only lowercase ASCII letters, digits, '-' or '_'".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Parses a `SKILL.md` document with YAML-like frontmatter delimited by `---`.
pub fn parse_skill_markdown(
    raw: &str,
    scope: SkillScope,
    source_path: Option<String>,
) -> Result<SkillDocument> {
    let trimmed = raw.trim_start();
    let (frontmatter, body) = if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end_idx) = rest.find("\n---") {
            let fm = &rest[..end_idx];
            let after = &rest[end_idx + 4..];
            let body = after.trim_start_matches(['\r', '\n']).trim().to_string();
            (fm, body)
        } else {
            ("", trimmed.to_string())
        }
    } else {
        ("", trimmed.to_string())
    };

    let mut name = String::new();
    let mut description = String::new();
    let mut domain = "general".to_string();
    let mut roles = Vec::new();
    let mut recommended_tools = Vec::new();
    let mut auto_match = Vec::new();
    let mut detect_files = Vec::new();
    let mut min_model_tier = None;

    for line in frontmatter.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        match key {
            "name" => name = val.to_string(),
            "description" => description = val.to_string(),
            "domain" => domain = val.to_string(),
            "roles" => {
                roles = parse_inline_list(val)
                    .into_iter()
                    .filter_map(|r| match r.to_ascii_lowercase().as_str() {
                        "conductor" => Some(AgentRole::Conductor),
                        "coder" => Some(AgentRole::Coder),
                        "researcher" => Some(AgentRole::Researcher),
                        "verifier" => Some(AgentRole::Verifier),
                        _ => None,
                    })
                    .collect();
            }
            "tools" | "recommended_tools" => {
                recommended_tools = parse_inline_list(val);
            }
            "auto_match" => {
                auto_match = parse_inline_list(val);
            }
            "detect_files" => {
                detect_files = parse_inline_list(val);
            }
            "min_model_tier" => {
                min_model_tier = match val.to_ascii_lowercase().as_str() {
                    "small" => Some(ModelTier::Small),
                    "medium" => Some(ModelTier::Medium),
                    "large" => Some(ModelTier::Large),
                    _ => None,
                };
            }
            _ => {}
        }
    }

    if name.is_empty() {
        return Err(SymphonyError::Validation(
            "SKILL.md frontmatter is missing required 'name' field".into(),
        ));
    }
    if description.is_empty() {
        description = format!("Workflow playbook for {name}");
    }
    if roles.is_empty() {
        roles = vec![
            AgentRole::Conductor,
            AgentRole::Researcher,
            AgentRole::Coder,
            AgentRole::Verifier,
        ];
    }

    Ok(SkillDocument {
        name,
        description,
        scope,
        domain,
        roles,
        recommended_tools,
        auto_match,
        detect_files,
        min_model_tier,
        source_path,
        enabled: true,
        instructions: body,
    })
}

fn parse_inline_list(raw: &str) -> Vec<String> {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn dir_matches_manifest(dir: &Path, pattern: &str) -> bool {
    if let Some(ext) = pattern.strip_prefix("*.") {
        if ext.is_empty() {
            return false;
        }
        let dot_ext = &pattern[1..];
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        return entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.len() > dot_ext.len() && name.ends_with(dot_ext))
        });
    }
    dir.join(pattern).exists()
}

fn scope_priority(scope: SkillScope) -> u8 {
    match scope {
        SkillScope::Workspace => 2,
        SkillScope::Global => 1,
        SkillScope::Builtin => 0,
    }
}

/// Matches a normalized lowercase keyword or phrase against `haystack` at word boundaries,
/// allowing common English plural/verb inflections on the final word (for words >= 3 chars).
fn matches_keyword_phrase(haystack: &str, needle: &str) -> bool {
    if contains_word_phrase(haystack, needle) {
        return true;
    }
    let last_token = needle.rsplit(char::is_whitespace).next().unwrap_or(needle);
    if last_token.len() < 3 || !last_token.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    for suffix in ["s", "es", "ed", "ing"] {
        let candidate = format!("{needle}{suffix}");
        if contains_word_phrase(haystack, &candidate) {
            return true;
        }
    }
    if last_token.len() >= 4 && last_token.ends_with('e') {
        let stem = &needle[..needle.len() - 1];
        for suffix in ["ed", "ing"] {
            let candidate = format!("{stem}{suffix}");
            if contains_word_phrase(haystack, &candidate) {
                return true;
            }
        }
    }
    if last_token.len() >= 4 && last_token.ends_with('y') {
        let prev = last_token.as_bytes()[last_token.len() - 2];
        if !matches!(prev, b'a' | b'e' | b'i' | b'o' | b'u') {
            let stem = &needle[..needle.len() - 1];
            for suffix in ["ies", "ied"] {
                let candidate = format!("{stem}{suffix}");
                if contains_word_phrase(haystack, &candidate) {
                    return true;
                }
            }
        }
    }
    false
}

/// Checks whether `needle` appears in `haystack` bounded by non-alphanumeric characters
/// (so short keywords like `"ui"` or `"ci"` do not match `"build"` or `"specific"`).
fn contains_word_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut offset = 0usize;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}
