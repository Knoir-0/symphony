/// Returns all 16 built-in Symphony engineering `SKILL.md` playbooks embedded in the binary.
pub fn embedded_builtin_skills() -> Vec<(&'static str, &'static str)> {
    vec![
        // --- Core Engineering (5) ---
        (
            "codebase-explorer",
            r#"---
name: codebase-explorer
description: Rapidly map an unfamiliar repository's architecture, entrypoints, data flow, and test harness.
domain: core_engineering
roles: [researcher, conductor, coder]
tools: [list_dir, find_files, grep_search, symbol_outline, read_file, git_log]
auto_match: [explore, architecture, understand, overview, where is, how does]
min_model_tier: small
---
# Codebase Explorer Playbook

1. **Map the Top-Level Layout**: Call `list_dir` on `.` and inspect manifests (`Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, `README.md`).
2. **Locate Entrypoints & Core Modules**: Use `find_files` and `symbol_outline` to identify main binaries, services, routers, and domain models.
3. **Trace Call Chains**: Use `grep_search` on key symbols to follow request/data flow end-to-end.
4. **Check Recent History**: Run `git_log` (limit 10) to see recent conventions and active areas of change.
5. **Deliver a Crisp Brief**: Summarize exact file paths, line ranges, key interfaces, and the test command — never guess paths you did not inspect.
"#,
        ),
        (
            "bug-hunter-debugger",
            r#"---
name: bug-hunter-debugger
description: Systematically reproduce, root-cause, fix, and add regression tests for software bugs.
domain: core_engineering
roles: [researcher, coder, conductor, verifier]
tools: [grep_search, read_file, git_log, git_blame, run_tests, run_shell, edit_file]
auto_match: [bug, fix, crash, panic, error, failing, broken, regression, debug]
min_model_tier: small
---
# Bug Hunter & Debugger Playbook

1. **Reproduce First**: Run `run_tests` or a targeted `run_shell` command to observe the exact failure, stack trace, or panic.
2. **Trace Root Cause**: Use `grep_search` and `read_file` (with line ranges) around the failing symbol. Use `git_log` / `git_blame` if a recent commit introduced the regression.
3. **Form a Minimal Hypothesis**: Identify the exact invariant being violated before editing any code.
4. **Apply Surgical Fix**: Use `edit_file` to fix the root cause (avoid masking errors or broad rewrites).
5. **Add a Regression Test**: Write a focused unit/integration test that would fail before your fix and passes after.
6. **Verify Cleanly**: Run `run_tests` and `run_linter` until both pass with zero warnings.
"#,
        ),
        (
            "tdd-feature-builder",
            r#"---
name: tdd-feature-builder
description: Implement new features cleanly using test-driven development, incremental edits, and full verification.
domain: core_engineering
roles: [conductor, coder]
tools: [find_files, grep_search, read_file, edit_file, write_file, run_tests, run_linter]
auto_match: [implement, add feature, build, create, support, endpoint, command]
min_model_tier: small
---
# TDD Feature Builder Playbook

1. **Study Existing Patterns**: Find a similar feature using `grep_search` and `read_file` to match naming, error handling, and module structure.
2. **Design Interfaces**: Keep public types minimal, well-typed, and backwards-compatible.
3. **Write/Update Tests**: Add unit and/or integration tests covering the happy path and key edge cases.
4. **Implement Incrementally**: Use `edit_file` or `write_file` to implement the feature cleanly.
5. **Iterate Until Green**: Run `run_tests` and `run_linter`. Read full compiler/test diagnostics and fix every issue before completing.
"#,
        ),
        (
            "safe-refactor",
            r#"---
name: safe-refactor
description: Refactor code structure without changing external behavior, verified at every step by tests and diffs.
domain: core_engineering
roles: [conductor, coder, verifier]
tools: [grep_search, symbol_outline, read_file, edit_file, run_tests, run_linter, git_diff]
auto_match: [refactor, clean up, simplify, extract, rename, deduplicate, modularize]
min_model_tier: small
---
# Safe Refactoring Playbook

1. **Establish a Green Baseline**: Run `run_tests` before making any edits so you know tests pass initially.
2. **Audit All Callers**: Use `grep_search` to find every reference to symbols you plan to move or rename.
3. **Refactor in Small Steps**: Prefer `edit_file` over whole-file rewrites. Preserve public signatures unless explicitly asked to change them.
4. **Re-Verify Continuously**: Run `run_tests` and `run_linter`, then inspect `git_diff` to confirm no unintended behavioral drift.
"#,
        ),
        (
            "test-coverage-expander",
            r#"---
name: test-coverage-expander
description: Identify untested branches, edge cases, and error paths and add fast, deterministic tests.
domain: core_engineering
roles: [researcher, coder, verifier]
tools: [find_files, read_file, symbol_outline, edit_file, write_file, run_tests]
auto_match: [test, tests, coverage, unit test, integration test, edge case]
min_model_tier: small
---
# Test Coverage Expander Playbook

1. **Locate Existing Test Conventions**: Use `find_files` and `read_file` to see how unit/integration tests and fixtures are structured.
2. **Enumerate Edge Cases**: Check boundary inputs, empty/null values, invalid inputs, error propagation, and concurrency/state transitions.
3. **Write Deterministic Tests**: Avoid flaky sleeps or external network dependencies; use tempdirs/mocks where appropriate.
4. **Run & Confirm**: Execute `run_tests` and confirm all new and existing tests pass quickly.
"#,
        ),
        // --- Language & Stack Specialists (4) ---
        (
            "rust-systems-engineer",
            r#"---
name: rust-systems-engineer
description: Idiomatic Rust development covering ownership, async Tokio, error handling, Cargo workspaces, and Clippy.
domain: language_stack
roles: [coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, run_tests, run_linter, lookup_package_docs]
auto_match: [rust, cargo, crate, tokio, clippy, borrow, lifetime, trait, serde]
min_model_tier: small
---
# Rust Systems Engineer Playbook

1. **Check Workspace Manifest**: Read `Cargo.toml` to respect workspace-inherited dependencies and MSRV.
2. **Idiomatic Practices**:
   - Propagate errors with `?` and typed `Result` rather than `.unwrap()` in library/production paths.
   - Avoid holding `std::sync::Mutex` guards across `.await` points; clone data or use `tokio::sync::Mutex`.
   - Keep structs `Serialize`/`Deserialize` backwards-compatible using `#[serde(default)]` for new optional fields.
3. **Verify Thoroughly**: Run `cargo test` (or targeted `cargo test -p <crate>`) and `cargo clippy --all-targets`.
"#,
        ),
        (
            "typescript-react-engineer",
            r#"---
name: typescript-react-engineer
description: Modern TypeScript, React 19, Vite, and Tailwind CSS engineering with strict type safety.
domain: language_stack
roles: [coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_linter, run_tests, lookup_package_docs]
auto_match: [react, typescript, tsx, vite, tailwind, frontend, component, ui, css]
min_model_tier: small
---
# TypeScript & React Engineer Playbook

1. **Inspect Package & Types**: Read `package.json`, `tsconfig.json`, and `src/types.ts` before adding components or API calls.
2. **Strict Type Safety**: Avoid `any`; keep frontend interfaces aligned with backend JSON schemas.
3. **Clean Component State**: Handle loading, empty, and error states gracefully; clean up SSE/WebSocket/timer effects in `useEffect`.
4. **Verify**: Run `npx tsc --noEmit` and `npm run build` (via `run_linter` / `run_shell`) to ensure zero TypeScript or bundler errors.
"#,
        ),
        (
            "python-backend-engineer",
            r#"---
name: python-backend-engineer
description: Clean Python 3.10+ engineering with type hints, pytest/unittest, ruff linting, and virtual environment awareness.
domain: language_stack
roles: [coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, run_tests, run_linter, lookup_package_docs]
auto_match: [python, pytest, fastapi, django, flask, pyproject, ruff, pip]
min_model_tier: small
---
# Python Backend Engineer Playbook

1. **Inspect Environment**: Check `pyproject.toml`, `requirements.txt`, or `pytest.ini` to see tooling and Python version.
2. **Write Typed, Idiomatic Python**: Use type annotations, context managers, dataclasses/Pydantic models, and explicit exception handling.
3. **Verify**: Run `pytest` or `python3 -m unittest` via `run_tests`, and `ruff check .` via `run_linter` if available.
"#,
        ),
        (
            "shell-devops-engineer",
            r#"---
name: shell-devops-engineer
description: Safe shell scripting, CI workflows, Dockerfiles, systemd/launchd services, and packaging automation.
domain: language_stack
roles: [coder, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_shell]
auto_match: [bash, shell, script, docker, ci, github actions, systemd, packaging, deploy]
min_model_tier: small
---
# Shell & DevOps Engineer Playbook

1. **Defensive Shell Scripts**: Start bash scripts with `set -euo pipefail`, quote all variable expansions (`"$var"`), and check required tools upfront.
2. **Idempotency**: Ensure install/build scripts can be safely re-run without corrupting state.
3. **Lint & Dry-Run**: Validate scripts with `bash -n <script>` (or `shellcheck` if installed) via `run_shell`.
"#,
        ),
        // --- Quality, Security & Review (3) ---
        (
            "pr-code-reviewer",
            r#"---
name: pr-code-reviewer
description: Conduct a thorough, actionable code review of diffs focusing on correctness, edge cases, and maintainability.
domain: quality_security
roles: [verifier, conductor, researcher]
tools: [git_diff, git_status, read_file, grep_search, run_tests, run_linter]
auto_match: [review, audit diff, code review, check pr, inspect changes]
min_model_tier: small
---
# PR Code Reviewer Playbook

1. **Inspect the Full Diff**: Run `git_diff` and `git_status` to review every modified and newly added file.
2. **Check Correctness & Edge Cases**: Read surrounding context with `read_file` for any non-trivial logic changes. Look for off-by-one errors, missing error handling, race conditions, and backwards-compatibility breaks.
3. **Verify Tests & Lints**: Confirm `run_tests` and `run_linter` pass cleanly.
4. **Report Findings Clearly**: Categorize issues as **Blocker**, **Suggestion**, or **Nit** with exact `file:line` references.
"#,
        ),
        (
            "security-auditor",
            r#"---
name: security-auditor
description: Audit code and diffs for injection, path traversal, auth bypass, secret leaks, and unsafe command execution.
domain: quality_security
roles: [verifier, researcher, conductor]
tools: [grep_search, read_file, git_diff, find_files]
auto_match: [security, vulnerability, audit, auth, injection, traversal, tls, secret, cve]
min_model_tier: small
---
# Security Auditor Playbook

1. **Map Trust Boundaries**: Identify all external inputs (HTTP params, RPC payloads, file paths, env vars, subprocess args).
2. **Check High-Risk Sinks**: Use `grep_search` to inspect shell invocations (`Command::new`, `sh -c`, `exec`), path joins, SQL queries, deserialization, and crypto/TLS verification.
3. **Check for Secret Leaks**: Verify no hardcoded tokens, private keys, or credentials appear in code or diffs.
4. **Deliver Actionable Remediations**: For every finding, cite `file:line`, explain the attack vector, and provide a concrete fix.
"#,
        ),
        (
            "performance-profiler",
            r#"---
name: performance-profiler
description: Identify algorithmic bottlenecks, excessive allocations, blocking I/O on async threads, and N+1 queries.
domain: quality_security
roles: [researcher, coder, verifier]
tools: [grep_search, read_file, run_shell, run_tests, edit_file]
auto_match: [performance, slow, optimize, latency, memory, benchmark, bottleneck, profile]
min_model_tier: small
---
# Performance Profiler Playbook

1. **Measure Before Optimizing**: Establish a reproducible timing or benchmark command via `run_shell` or `run_tests`.
2. **Hunt Hot-Path Anti-Patterns**: Look for O(N^2) loops, repeated disk/DB reads inside loops, unnecessary cloning of large buffers, and synchronous I/O blocking async executors.
3. **Optimize Surgically**: Apply the highest-leverage fix with `edit_file` and re-measure to prove improvement without breaking correctness.
"#,
        ),
        // --- Git, Docs & Maintenance (4) ---
        (
            "git-pr-author",
            r#"---
name: git-pr-author
description: Prepare clean commits, push branches, and author clear, well-structured Pull Requests.
domain: git_docs_ops
roles: [conductor, coder]
tools: [git_status, git_diff, git_log, git_commit, git_push, create_pull_request, run_tests]
auto_match: [pull request, open pr, create pr, commit, push branch, ship]
min_model_tier: small
---
# Git & PR Author Playbook

1. **Verify Readiness**: Run `git_status`, `git_diff`, and `run_tests` to confirm all changes are intentional, clean, and passing.
2. **Match Repo Commit Style**: Check `git_log` (limit 5) to match existing commit message conventions.
3. **Commit & Push**: Use `git_commit` with a clear, concise summary, then `git_push` to the remote branch.
4. **Open Pull Request**: Call `create_pull_request` with a structured body containing Summary, Key Changes, and Verification Results.
"#,
        ),
        (
            "dependency-upgrader",
            r#"---
name: dependency-upgrader
description: Safely check and upgrade project dependencies using package registries, changelog research, and test verification.
domain: git_docs_ops
roles: [coder, researcher]
tools: [read_file, lookup_package_docs, web_search, edit_file, run_shell, run_tests, run_linter]
auto_match: [upgrade, update dependency, bump version, outdated, crate version, npm update]
min_model_tier: small
---
# Dependency Upgrader Playbook

1. **Inspect Manifests**: Read `Cargo.toml`, `package.json`, or `pyproject.toml`.
2. **Check Latest Versions**: Use `lookup_package_docs` (and `web_search` for breaking changes/migration guides) before bumping versions.
3. **Apply Minimal Upgrades**: Update versions with `edit_file` and regenerate lockfiles via `run_shell`.
4. **Fix Breaking Changes & Verify**: Run `run_tests` and `run_linter` until everything builds and passes cleanly.
"#,
        ),
        (
            "api-docs-writer",
            r#"---
name: api-docs-writer
description: Write accurate, concise READMEs, API docs, architecture notes, and inline doc comments grounded in actual code.
domain: git_docs_ops
roles: [coder, researcher]
tools: [find_files, symbol_outline, read_file, grep_search, edit_file, write_file]
auto_match: [document, docs, readme, docstring, api docs, guide, changelog]
min_model_tier: small
---
# API & Documentation Writer Playbook

1. **Read the Source of Truth**: Never invent flags, endpoints, or signatures. Inspect the real code using `symbol_outline`, `grep_search`, and `read_file`.
2. **Structure for Clarity**: Lead with a 2-sentence overview, concrete quick-start examples, parameter tables, and error cases.
3. **Verify Examples**: Confirm every file path, CLI flag, and API route matches the codebase verbatim.
"#,
        ),
        (
            "ci-failure-fixer",
            r#"---
name: ci-failure-fixer
description: Diagnose and fix failing CI builds, lint errors, formatting issues, and cross-platform compile breaks.
domain: git_docs_ops
roles: [coder, verifier]
tools: [read_file, grep_search, run_tests, run_linter, run_shell, edit_file, git_diff]
auto_match: [ci, build failed, compile error, lint error, clippy error, typecheck failed]
min_model_tier: small
---
# CI Failure Fixer Playbook

1. **Reproduce Locally**: Run the exact failing build, test, or lint command via `run_tests`, `run_linter`, or `run_shell`.
2. **Fix Root Errors Top-Down**: Address the first compiler/type error first, as downstream errors are often cascades.
3. **Re-Run Full Check Suite**: Confirm tests, linter, and formatting all succeed cleanly before finishing.
"#,
        ),
    ]
}
