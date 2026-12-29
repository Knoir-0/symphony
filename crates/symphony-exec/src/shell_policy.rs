//! POSIX-subset shell command parser, scoped policy evaluator, and future OS sandbox hook.

use std::path::Path;

use symphony_core::permissions::{
    GitAction, PermissionDecision, PermissionMatcher, PermissionPolicy, PolicyEvaluation,
    ToolInvocation,
};
use tokio::process::Command;

const MAX_SUBSTITUTION_DEPTH: usize = 4;

/// A single parsed shell command invocation extracted from a compound command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedShellSegment {
    /// Normalized command tokens with leading `KEY=VALUE` env assignments and redirections removed.
    pub argv: Vec<String>,
    /// File paths targeted by output redirections (`>`, `>>`, `2>`, `&>`, etc.), excluding `/dev/null` and fd dups.
    pub write_targets: Vec<String>,
    /// `true` if this segment uses an opaque or dynamic shell construct (`eval`, `sh -c`, unclosed subshell, etc.).
    pub opaque: bool,
}

impl ParsedShellSegment {
    /// Joins `argv` into a normalized single-space command string for rule matching.
    pub fn normalized_command(&self) -> String {
        self.argv.join(" ")
    }
}

/// Result of parsing a shell command string into its constituent segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedShellCommand {
    pub segments: Vec<ParsedShellSegment>,
    pub has_unparseable_syntax: bool,
}

/// Parses a POSIX-subset shell command string into individual command segments,
/// splitting on `;`, `&&`, `||`, `|`, `&`, and newlines, extracting write redirections,
/// stripping leading `VAR=val` env assignments, and recursively parsing `$(...)` / `` `...` ``.
pub fn parse_shell_command(input: &str) -> ParsedShellCommand {
    let mut segments = Vec::new();
    let mut has_unparseable_syntax = false;
    parse_into_segments(input, 0, &mut segments, &mut has_unparseable_syntax);
    ParsedShellCommand {
        segments,
        has_unparseable_syntax,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RawToken {
    Word(String),
    Separator,
    RedirectOut,
    RedirectIn,
}

fn parse_into_segments(
    input: &str,
    depth: usize,
    out: &mut Vec<ParsedShellSegment>,
    unparseable: &mut bool,
) {
    if depth > MAX_SUBSTITUTION_DEPTH {
        *unparseable = true;
        return;
    }

    let mut nested_subs: Vec<String> = Vec::new();
    let tokens = tokenize_shell(input, &mut nested_subs, unparseable);

    // Process nested command substitutions `$(...)` and `` `...` `` first/alongside.
    for sub in nested_subs {
        parse_into_segments(&sub, depth + 1, out, unparseable);
    }

    let mut cur_argv: Vec<String> = Vec::new();
    let mut cur_writes: Vec<String> = Vec::new();
    let mut expect_write_target = false;
    let mut expect_read_target = false;

    let flush =
        |argv: &mut Vec<String>, writes: &mut Vec<String>, out: &mut Vec<ParsedShellSegment>| {
            // Strip leading env assignments `KEY=val` before the actual binary.
            let mut first_cmd_idx = 0;
            while first_cmd_idx < argv.len() && is_env_assignment(&argv[first_cmd_idx]) {
                first_cmd_idx += 1;
            }
            let cleaned_argv: Vec<String> = argv.drain(..).skip(first_cmd_idx).collect();
            let cleaned_writes: Vec<String> = std::mem::take(writes);

            if cleaned_argv.is_empty() && cleaned_writes.is_empty() {
                return;
            }
            let opaque = is_opaque_argv(&cleaned_argv);
            out.push(ParsedShellSegment {
                argv: cleaned_argv,
                write_targets: cleaned_writes,
                opaque,
            });
        };

    for tok in tokens {
        match tok {
            RawToken::Separator => {
                expect_write_target = false;
                expect_read_target = false;
                flush(&mut cur_argv, &mut cur_writes, out);
            }
            RawToken::RedirectOut => {
                expect_write_target = true;
                expect_read_target = false;
            }
            RawToken::RedirectIn => {
                expect_read_target = true;
                expect_write_target = false;
            }
            RawToken::Word(w) => {
                if expect_write_target {
                    expect_write_target = false;
                    let trimmed = w.trim();
                    if !trimmed.is_empty() && trimmed != "/dev/null" && !trimmed.starts_with('&') {
                        cur_writes.push(trimmed.to_string());
                    }
                } else if expect_read_target {
                    expect_read_target = false;
                } else {
                    cur_argv.push(w);
                }
            }
        }
    }
    flush(&mut cur_argv, &mut cur_writes, out);
}

fn tokenize_shell(
    input: &str,
    nested_subs: &mut Vec<String>,
    unparseable: &mut bool,
) -> Vec<RawToken> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_word = false;

    let push_word = |tokens: &mut Vec<RawToken>, current: &mut String, in_word: &mut bool| {
        if *in_word {
            tokens.push(RawToken::Word(std::mem::take(current)));
            *in_word = false;
        }
    };

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            // Whitespace (except newline which is a command separator)
            ' ' | '\t' | '\r' => {
                push_word(&mut tokens, &mut current, &mut in_word);
                i += 1;
            }
            '\n' | ';' => {
                push_word(&mut tokens, &mut current, &mut in_word);
                tokens.push(RawToken::Separator);
                i += 1;
            }
            '#' if !in_word => {
                // Shell comment until end of line.
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '|' => {
                push_word(&mut tokens, &mut current, &mut in_word);
                if i + 1 < chars.len() && chars[i + 1] == '|' {
                    i += 2;
                } else {
                    i += 1;
                }
                tokens.push(RawToken::Separator);
            }
            '&' => {
                push_word(&mut tokens, &mut current, &mut in_word);
                if i + 1 < chars.len() && chars[i + 1] == '>' {
                    i += 2;
                    if i < chars.len() && chars[i] == '>' {
                        i += 1;
                    }
                    tokens.push(RawToken::RedirectOut);
                } else if i + 1 < chars.len() && chars[i + 1] == '&' {
                    i += 2;
                    tokens.push(RawToken::Separator);
                } else {
                    i += 1;
                    tokens.push(RawToken::Separator);
                }
            }
            '>' => {
                // Handle fd prefix like `2>` or `1>>` by dropping the trailing digit token if it was purely an fd.
                if in_word && current.len() == 1 && current.chars().all(|c| c.is_ascii_digit()) {
                    current.clear();
                    in_word = false;
                } else {
                    push_word(&mut tokens, &mut current, &mut in_word);
                }
                i += 1;
                if i < chars.len() && (chars[i] == '>' || chars[i] == '|') {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '&' {
                    // e.g. `2>&1` -> consume `&1` as fd dup, not a file write target.
                    i += 1;
                    while i < chars.len()
                        && !chars[i].is_whitespace()
                        && !matches!(chars[i], ';' | '|' | '&' | '>' | '<')
                    {
                        i += 1;
                    }
                } else {
                    tokens.push(RawToken::RedirectOut);
                }
            }
            '<' => {
                push_word(&mut tokens, &mut current, &mut in_word);
                i += 1;
                if i < chars.len() && chars[i] == '<' {
                    i += 1;
                    if i < chars.len() && chars[i] == '<' {
                        i += 1;
                    }
                }
                tokens.push(RawToken::RedirectIn);
            }
            '\'' => {
                in_word = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        closed = true;
                        i += 1;
                        break;
                    }
                    current.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    *unparseable = true;
                }
            }
            '"' => {
                in_word = true;
                i += 1;
                let mut closed = false;
                while i < chars.len() {
                    if chars[i] == '"' {
                        closed = true;
                        i += 1;
                        break;
                    }
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        current.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '(' {
                        if let Some((sub, next_i)) = extract_dollar_paren(&chars, i) {
                            nested_subs.push(sub);
                            current.push_str("$(...)");
                            i = next_i;
                            continue;
                        } else {
                            *unparseable = true;
                            i = chars.len();
                            break;
                        }
                    }
                    if chars[i] == '`' {
                        if let Some((sub, next_i)) = extract_backtick(&chars, i) {
                            nested_subs.push(sub);
                            current.push_str("`...`");
                            i = next_i;
                            continue;
                        } else {
                            *unparseable = true;
                            i = chars.len();
                            break;
                        }
                    }
                    current.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    *unparseable = true;
                }
            }
            '\\' => {
                in_word = true;
                if i + 1 < chars.len() {
                    current.push(chars[i + 1]);
                    i += 2;
                } else {
                    *unparseable = true;
                    i += 1;
                }
            }
            '$' if i + 1 < chars.len() && chars[i + 1] == '(' => {
                in_word = true;
                if let Some((sub, next_i)) = extract_dollar_paren(&chars, i) {
                    nested_subs.push(sub);
                    current.push_str("$(...)");
                    i = next_i;
                } else {
                    *unparseable = true;
                    break;
                }
            }
            '`' => {
                in_word = true;
                if let Some((sub, next_i)) = extract_backtick(&chars, i) {
                    nested_subs.push(sub);
                    current.push_str("`...`");
                    i = next_i;
                } else {
                    *unparseable = true;
                    break;
                }
            }
            '(' | ')' => {
                // Subshell grouping: treat as separator so inner commands are parsed as segments.
                push_word(&mut tokens, &mut current, &mut in_word);
                tokens.push(RawToken::Separator);
                i += 1;
            }
            _ => {
                in_word = true;
                current.push(ch);
                i += 1;
            }
        }
    }

    push_word(&mut tokens, &mut current, &mut in_word);
    tokens
}

fn extract_dollar_paren(chars: &[char], start: usize) -> Option<(String, usize)> {
    // Assumes chars[start] == '$' and chars[start + 1] == '('
    let mut i = start + 2;
    let mut depth = 1usize;
    let mut inner = String::new();
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let ch = chars[i];
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            inner.push(ch);
            i += 1;
            continue;
        }
        if in_double {
            if ch == '\\' && i + 1 < chars.len() {
                inner.push(ch);
                inner.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            inner.push(ch);
            i += 1;
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                inner.push(ch);
                i += 1;
            }
            '"' => {
                in_double = true;
                inner.push(ch);
                i += 1;
            }
            '(' => {
                depth += 1;
                inner.push(ch);
                i += 1;
            }
            ')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some((inner, i));
                }
                inner.push(ch);
            }
            _ => {
                inner.push(ch);
                i += 1;
            }
        }
    }
    None
}

fn extract_backtick(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut i = start + 1;
    let mut inner = String::new();
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            inner.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if chars[i] == '`' {
            return Some((inner, i + 1));
        }
        inner.push(chars[i]);
        i += 1;
    }
    None
}

fn is_env_assignment(token: &str) -> bool {
    let Some((key, _)) = token.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_opaque_argv(argv: &[String]) -> bool {
    let Some(first) = argv.first().map(String::as_str) else {
        return false;
    };
    // Variable expansion or substitution in command position (`$CMD`, `${X}do`, etc.).
    if first.contains('$') || first.contains('`') {
        return true;
    }
    let bin = first.rsplit('/').next().unwrap_or(first);
    if matches!(bin, "eval" | "exec" | "source" | "." | "xargs") {
        return true;
    }
    if bin == "env"
        && argv
            .iter()
            .skip(1)
            .any(|a| a == "-S" || a.starts_with("--split-string"))
    {
        return true;
    }
    if matches!(bin, "sh" | "bash" | "zsh" | "dash" | "fish")
        && argv.iter().skip(1).any(|a| {
            a == "-c"
                || a == "--command"
                || (a.starts_with('-') && !a.starts_with("--") && a.contains('c'))
        })
    {
        return true;
    }
    false
}

/// Unwraps transparent/wrapper command prefixes (`env`, `command`, `builtin`, `nohup`, `nice`,
/// `timeout`, `time`, `xargs`) so policy and hard-safety checks also inspect the wrapped binary.
pub fn unwrap_command_wrappers(argv: &[String]) -> Vec<Vec<String>> {
    let mut unwrapped = Vec::new();
    let mut current: &[String] = argv;
    for _ in 0..MAX_SUBSTITUTION_DEPTH {
        let Some(next) = unwrap_single_wrapper(current) else {
            break;
        };
        if next.is_empty() {
            break;
        }
        unwrapped.push(next.to_vec());
        current = next;
    }
    unwrapped
}

fn unwrap_single_wrapper(argv: &[String]) -> Option<&[String]> {
    let first = argv.first()?.as_str();
    let bin = first.rsplit('/').next().unwrap_or(first);
    match bin {
        "env" => {
            let mut i = 1;
            while i < argv.len() {
                let a = argv[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if matches!(
                    a,
                    "-u" | "--unset" | "-C" | "--chdir" | "-S" | "--split-string"
                ) {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') || is_env_assignment(a) {
                    i += 1;
                    continue;
                }
                break;
            }
            (i < argv.len()).then(|| &argv[i..])
        }
        "command" | "builtin" | "nohup" | "time" => {
            let mut i = 1;
            while i < argv.len() {
                let a = argv[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            (i < argv.len()).then(|| &argv[i..])
        }
        "nice" => {
            let mut i = 1;
            while i < argv.len() {
                let a = argv[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if matches!(a, "-n" | "--adjustment") {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            (i < argv.len()).then(|| &argv[i..])
        }
        "timeout" => {
            let mut i = 1;
            while i < argv.len() {
                let a = argv[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if matches!(a, "-s" | "--signal" | "-k" | "--kill-after") {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                // First positional argument to `timeout` is the duration; skip it.
                i += 1;
                break;
            }
            (i < argv.len()).then(|| &argv[i..])
        }
        "xargs" => {
            let mut i = 1;
            while i < argv.len() {
                let a = argv[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if matches!(
                    a,
                    "-I" | "-L" | "-n" | "-P" | "-s" | "-d" | "-E" | "-J" | "-R" | "-a"
                ) {
                    i += 2;
                    continue;
                }
                if a.starts_with('-') {
                    i += 1;
                    continue;
                }
                break;
            }
            (i < argv.len()).then(|| &argv[i..])
        }
        _ => None,
    }
}

/// Evaluates an entire shell command string against a [`PermissionPolicy`], parsing all segments,
/// subshells, wrapper prefixes, and write redirections, and returning the strictest [`PolicyEvaluation`].
pub fn evaluate_shell_command(policy: &PermissionPolicy, command: &str) -> PolicyEvaluation {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return PolicyEvaluation {
            decision: PermissionDecision::Deny,
            matched_rule_id: None,
            reason: "shell command cannot be empty".into(),
            suggested_rule: None,
        };
    }

    let parsed = parse_shell_command(trimmed);
    if parsed.has_unparseable_syntax {
        let decision = if policy.interactive {
            PermissionDecision::Ask
        } else {
            PermissionDecision::Deny
        };
        return PolicyEvaluation {
            decision,
            matched_rule_id: None,
            reason: "shell command contains unclosed quotes or unsupported nested syntax".into(),
            suggested_rule: None,
        };
    }

    if parsed.segments.is_empty() {
        return PolicyEvaluation {
            decision: PermissionDecision::Deny,
            matched_rule_id: None,
            reason: "shell command contains no executable segments".into(),
            suggested_rule: None,
        };
    }

    let mut strictest: Option<PolicyEvaluation> = None;

    let mut consider = |eval: PolicyEvaluation| {
        strictest = Some(match strictest.take() {
            None => eval,
            Some(prev) if eval.decision > prev.decision => eval,
            Some(prev) => prev,
        });
    };

    for seg in &parsed.segments {
        consider(evaluate_single_argv(
            policy,
            &seg.argv,
            &seg.write_targets,
            seg.opaque,
        ));
        for inner_argv in unwrap_command_wrappers(&seg.argv) {
            let inner_opaque = is_opaque_argv(&inner_argv);
            consider(evaluate_single_argv(
                policy,
                &inner_argv,
                &seg.write_targets,
                inner_opaque,
            ));
        }
    }

    strictest.unwrap_or_else(|| PolicyEvaluation {
        decision: PermissionDecision::Deny,
        matched_rule_id: None,
        reason: "shell command could not be evaluated".into(),
        suggested_rule: None,
    })
}

fn evaluate_single_argv(
    policy: &PermissionPolicy,
    argv: &[String],
    write_targets: &[String],
    opaque: bool,
) -> PolicyEvaluation {
    let cmd_str = argv.join(" ");
    let mut seg_eval = policy.evaluate(&ToolInvocation::ShellSegment {
        command: cmd_str.clone(),
        write_targets: write_targets.to_vec(),
    });

    // Opaque constructs (`eval`, `sh -c`, `xargs`, `$CMD`) must never auto-allow under presets
    // unless an explicit user rule matched them.
    if opaque
        && seg_eval.decision == PermissionDecision::Allow
        && seg_eval.matched_rule_id.is_none()
    {
        seg_eval = PolicyEvaluation {
            decision: if policy.interactive {
                PermissionDecision::Ask
            } else {
                PermissionDecision::Deny
            },
            matched_rule_id: None,
            reason: format!("opaque shell construct `{cmd_str}` requires explicit approval"),
            suggested_rule: Some(PermissionMatcher::Shell { pattern: cmd_str }),
        };
    }

    // Prevent `run_shell` from bypassing `git` remote/commit policy rules.
    if let Some(git_inv) = extract_git_invocation(argv) {
        let git_eval = policy.evaluate(&git_inv);
        if git_eval.decision > seg_eval.decision {
            seg_eval = git_eval;
        }
    }

    seg_eval
}

fn extract_git_invocation(argv: &[String]) -> Option<ToolInvocation> {
    let first = argv.first()?.as_str();
    let bin = first.rsplit('/').next().unwrap_or(first);
    if bin == "git" {
        let sub = argv.get(1)?.as_str();
        let action = match sub {
            "status" => GitAction::Status,
            "diff" => GitAction::Diff,
            "show" => GitAction::Show,
            "log" => GitAction::Log,
            "blame" => GitAction::Blame,
            "commit" => GitAction::Commit,
            "push" => GitAction::Push,
            _ => return None,
        };
        let target = argv.iter().skip(2).find(|a| !a.starts_with('-')).cloned();
        return Some(ToolInvocation::Git { action, target });
    }
    if bin == "gh"
        && argv.get(1).map(String::as_str) == Some("pr")
        && argv.get(2).map(String::as_str) == Some("create")
    {
        return Some(ToolInvocation::Git {
            action: GitAction::CreatePr,
            target: None,
        });
    }
    None
}

/// Extensible hook for OS-level process sandboxing (e.g. macOS `sandbox-exec` or Linux `bwrap`/Landlock)
/// without coupling the scoped permission policy layer to OS-specific primitives.
pub trait ShellSandboxBackend: Send + Sync {
    /// Builds the `tokio::process::Command` that will execute `shell_command` confined to `worktree_root`.
    fn build_command(&self, shell_command: &str, worktree_root: &Path) -> Command;
}

/// Returns `true` if an environment variable name is safe to forward into `run_shell` child
/// processes. Uses a strict allowlist of POSIX/toolchain variables plus a defense-in-depth denylist
/// for secret/credential/loader variables.
pub fn is_allowed_shell_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("DYLD_")
        || upper.starts_with("LD_")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("KEY")
        || upper.contains("PASS")
        || upper.contains("AUTH")
        || upper.contains("CREDENTIAL")
        || upper.contains("COOKIE")
    {
        return false;
    }

    if upper.starts_with("LC_") {
        return true;
    }

    matches!(
        key,
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "SHELL"
            | "TERM"
            | "COLORTERM"
            | "LANG"
            | "TZ"
            | "TMPDIR"
            | "TEMP"
            | "TMP"
            | "CARGO_HOME"
            | "RUSTUP_HOME"
            | "RUSTC_WRAPPER"
            | "SCCACHE_DIR"
            | "GOPATH"
            | "GOROOT"
            | "GOMODCACHE"
            | "GOCACHE"
            | "VIRTUAL_ENV"
            | "CONDA_PREFIX"
            | "UV_CACHE_DIR"
            | "PIP_CACHE_DIR"
            | "NPM_CONFIG_CACHE"
            | "PNPM_HOME"
            | "YARN_CACHE_FOLDER"
            | "BUN_INSTALL"
            | "NVM_DIR"
            | "FNM_DIR"
            | "VOLTA_HOME"
            | "MISE_DATA_DIR"
            | "MISE_CACHE_DIR"
            | "MISE_CONFIG_DIR"
            | "MISE_STATE_DIR"
            | "JAVA_HOME"
            | "ANDROID_HOME"
            | "ANDROID_SDK_ROOT"
            | "ANDROID_NDK_HOME"
            | "GRADLE_USER_HOME"
            | "M2_HOME"
            | "DOTNET_ROOT"
            | "SDKROOT"
            | "DEVELOPER_DIR"
            | "XDG_CACHE_HOME"
            | "XDG_CONFIG_HOME"
            | "XDG_DATA_HOME"
            | "XDG_STATE_HOME"
            | "XDG_RUNTIME_DIR"
            | "PKG_CONFIG_PATH"
            | "CMAKE_PREFIX_PATH"
    )
}

/// Collects the scrubbed environment map from an arbitrary iterator of `(key, value)` pairs.
pub fn filter_shell_env<I, K, V>(vars: I) -> Vec<(String, String)>
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    vars.into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .filter(|(k, _)| is_allowed_shell_env_key(k))
        .collect()
}

/// Default cross-platform runner that spawns `sh -c <cmd>` with `current_dir(worktree_root)`,
/// a scrubbed environment, and non-interactive CI environment variables.
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectWorktreeSandbox;

impl ShellSandboxBackend for DirectWorktreeSandbox {
    fn build_command(&self, shell_command: &str, worktree_root: &Path) -> Command {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(shell_command)
            .current_dir(worktree_root)
            .env_clear()
            .envs(filter_shell_env(std::env::vars()))
            .env("CI", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("CARGO_TERM_COLOR", "never")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("NO_COLOR", "1");
        if let Some(parent) = worktree_root.parent() {
            cmd.env("GIT_CEILING_DIRECTORIES", parent);
        }
        cmd
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use symphony_core::permissions::{PermissionRule, PermissionScopeLevel, PolicyPreset};
    use uuid::Uuid;

    use super::*;

    #[test]
    fn parses_chains_pipes_env_prefixes_quotes_and_redirections() {
        let parsed = parse_shell_command(
            r#"RUST_LOG=debug cargo test --workspace 2>&1 | tee output.log && git status > status.txt"#,
        );
        assert!(!parsed.has_unparseable_syntax);
        assert_eq!(parsed.segments.len(), 3);
        assert_eq!(
            parsed.segments[0].normalized_command(),
            "cargo test --workspace"
        );
        assert!(parsed.segments[0].write_targets.is_empty());
        assert_eq!(parsed.segments[1].normalized_command(), "tee output.log");
        assert_eq!(parsed.segments[2].normalized_command(), "git status");
        assert_eq!(parsed.segments[2].write_targets, vec!["status.txt"]);
    }

    #[test]
    fn parses_command_substitutions_and_catches_hidden_commands() {
        let policy = PermissionPolicy::from_preset(PolicyPreset::Agent);
        // `echo $(sudo whoami)` must be hard-denied because `sudo whoami` is parsed out!
        let eval = evaluate_shell_command(&policy, "echo $(sudo whoami)");
        assert_eq!(eval.decision, PermissionDecision::Deny);

        // `echo $(curl https://evil.example)` must escalate to Ask, not Allow via `echo`.
        let eval_curl = evaluate_shell_command(&policy, "echo $(curl https://evil.example)");
        assert_eq!(eval_curl.decision, PermissionDecision::Ask);
    }

    #[test]
    fn redirection_escape_and_plan_mode_redirections_are_blocked() {
        let agent = PermissionPolicy::from_preset(PolicyPreset::Agent);
        assert_eq!(
            evaluate_shell_command(&agent, "echo hi > ../escape.txt").decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            evaluate_shell_command(&agent, "echo hi > .git/HEAD").decision,
            PermissionDecision::Deny
        );
        assert_eq!(
            evaluate_shell_command(&agent, "cargo test > /dev/null 2>&1").decision,
            PermissionDecision::Allow
        );

        let plan = PermissionPolicy::from_preset(PolicyPreset::Plan);
        assert_eq!(
            evaluate_shell_command(&plan, "rg fn src/ | head -n 20").decision,
            PermissionDecision::Allow
        );
        assert_eq!(
            evaluate_shell_command(&plan, "rg fn src/ > results.txt").decision,
            PermissionDecision::Deny
        );
    }

    #[test]
    fn all_git_commands_via_run_shell_are_hard_denied() {
        let agent = PermissionPolicy::from_preset(PolicyPreset::Agent);
        let standard = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(symphony_core::permissions::TrustProfile::StandardDev);
        let trusted = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(symphony_core::permissions::TrustProfile::Trusted);

        for policy in [&agent, &standard, &trusted] {
            assert_eq!(
                evaluate_shell_command(policy, "git status").decision,
                PermissionDecision::Deny
            );
            assert_eq!(
                evaluate_shell_command(policy, "git diff").decision,
                PermissionDecision::Deny
            );
            assert_eq!(
                evaluate_shell_command(policy, "git add . && git commit -m x").decision,
                PermissionDecision::Deny
            );
            assert_eq!(
                evaluate_shell_command(policy, "cargo test && git push origin main").decision,
                PermissionDecision::Deny
            );
            assert_eq!(
                evaluate_shell_command(policy, "echo $(/usr/bin/git rev-parse HEAD)").decision,
                PermissionDecision::Deny
            );
        }

        // Even an explicit Allow rule cannot bypass hard-denied external git.
        let allow_git = PermissionRule {
            id: Uuid::new_v4(),
            scope: PermissionScopeLevel::Workspace,
            workspace_id: None,
            matcher: PermissionMatcher::Shell {
                pattern: "git *".into(),
            },
            decision: PermissionDecision::Allow,
            description: Some("Attempt to allow git".into()),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let overridden = trusted.with_rules(vec![], vec![allow_git], vec![]);
        assert_eq!(
            evaluate_shell_command(&overridden, "git status").decision,
            PermissionDecision::Deny
        );
    }

    #[test]
    fn opaque_and_unclosed_shell_constructs_require_approval() {
        let agent = PermissionPolicy::from_preset(PolicyPreset::Agent);
        assert_eq!(
            evaluate_shell_command(&agent, "sh -c 'rm -rf build'").decision,
            PermissionDecision::Ask
        );
        assert_eq!(
            evaluate_shell_command(&agent, "bash -ec 'echo hi'").decision,
            PermissionDecision::Ask
        );
        assert_eq!(
            evaluate_shell_command(&agent, "echo 'unclosed quote").decision,
            PermissionDecision::Ask
        );
        // Variable indirection in command position must never auto-allow even in Trusted mode.
        let trusted = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(symphony_core::permissions::TrustProfile::Trusted);
        assert_eq!(
            evaluate_shell_command(&trusted, "$CMD arg1").decision,
            PermissionDecision::Ask
        );
        assert_eq!(
            evaluate_shell_command(&trusted, "echo hi | xargs rm").decision,
            PermissionDecision::Ask
        );
    }

    #[test]
    fn command_wrappers_cannot_bypass_hard_deny() {
        let trusted = PermissionPolicy::from_preset(PolicyPreset::Agent)
            .with_trust_profile(symphony_core::permissions::TrustProfile::Trusted);

        for cmd in [
            "env git push origin main",
            "env FOO=1 /usr/bin/git status",
            "env nohup sudo rm -rf /tmp/x",
            "command git diff",
            "nohup sudo reboot",
            "timeout 10 git status",
            "nice -n 5 git log",
            "echo foo | xargs -0 git add",
        ] {
            assert_eq!(
                evaluate_shell_command(&trusted, cmd).decision,
                PermissionDecision::Deny,
                "wrapper command `{cmd}` must be hard-denied"
            );
        }
    }

    #[test]
    fn env_filter_scrubs_secrets_and_keeps_safe_toolchain_vars() {
        let filtered = filter_shell_env([
            ("PATH", "/usr/bin:/bin"),
            ("HOME", "/Users/dev"),
            ("CARGO_HOME", "/Users/dev/.cargo"),
            ("LC_ALL", "en_US.UTF-8"),
            ("SSH_AUTH_SOCK", "/tmp/ssh-agent.sock"),
            ("AWS_SECRET_ACCESS_KEY", "topsecret"),
            ("GITHUB_TOKEN", "ghp_123"),
            ("OPENAI_API_KEY", "sk-123"),
            ("DYLD_INSERT_LIBRARIES", "/tmp/evil.dylib"),
            ("LD_PRELOAD", "/tmp/evil.so"),
            ("RANDOM_CUSTOM_SECRET", "nope"),
        ]);
        let keys: Vec<&str> = filtered.iter().map(|(k, _)| k.as_str()).collect();
        assert!(keys.contains(&"PATH"));
        assert!(keys.contains(&"HOME"));
        assert!(keys.contains(&"CARGO_HOME"));
        assert!(keys.contains(&"LC_ALL"));
        assert!(!keys.contains(&"SSH_AUTH_SOCK"));
        assert!(!keys.contains(&"AWS_SECRET_ACCESS_KEY"));
        assert!(!keys.contains(&"GITHUB_TOKEN"));
        assert!(!keys.contains(&"OPENAI_API_KEY"));
        assert!(!keys.contains(&"DYLD_INSERT_LIBRARIES"));
        assert!(!keys.contains(&"LD_PRELOAD"));
        assert!(!keys.contains(&"RANDOM_CUSTOM_SECRET"));
    }
}
