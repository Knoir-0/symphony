/// Returns all 24 built-in Symphony engineering `SKILL.md` playbooks embedded in the binary.
pub fn embedded_builtin_skills() -> Vec<(&'static str, &'static str)> {
    vec![
        // --- Core Engineering & Planning (9) ---
        (
            "codebase-explorer",
            r#"---
name: codebase-explorer
description: Rapidly map an unfamiliar repository's architecture, entrypoints, data flow, and test harness.
domain: core_engineering
roles: [researcher, conductor, coder]
tools: [list_dir, find_files, grep_search, symbol_outline, read_file, git_log, recall_memory]
auto_match: [explore, architecture, understand codebase, overview, where is, how does, codebase layout, walk through]
min_model_tier: small
---
# Codebase Explorer Playbook

1. **Map the Top-Level Layout**: Call `list_dir` on `.` and inspect manifests (`Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, `CMakeLists.txt`, `build.gradle.kts`/`pom.xml`, `Package.swift`, `*.csproj`/`*.sln`, `README.md`).
2. **Locate Entrypoints & Core Modules**: Use `find_files` and `symbol_outline` to identify main binaries, services, routers, and domain models.
3. **Trace Call Chains**: Use `grep_search` on key symbols to follow request/data flow end-to-end.
4. **Check Recent History**: Run `git_log` (limit 10) to see recent conventions and active areas of change.
5. **Deliver a Crisp Brief**: Summarize exact file paths, line ranges, key interfaces, and the test command — never guess paths you did not inspect.
"#,
        ),
        (
            "implementation-planner",
            r#"---
name: implementation-planner
description: Produce a concrete, file-level architecture and implementation plan in read-only Plan mode before editing code.
domain: core_engineering
roles: [researcher, conductor, coder]
tools: [list_dir, find_files, grep_search, symbol_outline, read_file, git_log, git_diff, git_show]
auto_match: [plan, design, architect, proposal, spec, breakdown, implementation plan, architecture plan]
min_model_tier: small
---
# Implementation Planner Playbook

1. **Inspect Before Proposing**: Use `list_dir`, `find_files`, `grep_search`, and `read_file` to verify every file path, type, and function signature you reference.
2. **Scope the Change**: Identify the minimal set of files to create, modify, or delete, and note any backwards-compatibility or cross-crate impacts.
3. **Structure the Plan**:
   - **Goal & Constraints**: 2-sentence summary of what changes and what stays untouched.
   - **File-by-File Changes**: Exact paths, symbols, and concrete behavior changes.
   - **Risks & Edge Cases**: Concurrency, error handling, platform differences, or schema migrations.
   - **Verification Plan**: Exact test and lint commands to run once implemented.
"#,
        ),
        (
            "mesh-delegation",
            r#"---
name: mesh-delegation
description: Proactively orchestrate work across connected Symphony LAN devices via parallel subagents (`delegate_subtasks`) and Autonomous Coding Goals (`escalate_to_coding_goal`).
domain: core_engineering
roles: [conductor, researcher, coder]
tools: [get_mesh_status, get_goal_status, get_workspace_context, delegate_subtasks, escalate_to_coding_goal, revise_coding_goal, run_queued_goals, manage_job, find_files, grep_search, read_file]
auto_match: [orchestrate, orchestration, parallel, delegate, subagent, multi-file, multi-crate, across devices, across crates, across modules, whole codebase, entire codebase, all crates, frontend and backend, backend and frontend, mesh, fan out, connected devices, fleet, coding goal, queued goal]
min_model_tier: small
---
# Mesh Orchestration Playbook

Default to parallelizing and escalating multi-part work instead of grinding through everything serially on one device.

## 1. Pick the Right Execution Mode
- **Handle Locally**: Single-file questions, quick targeted edits, or when no remote peers are online.
- **Fan Out (`delegate_subtasks`)**: Any exploration, audit, review, comparison, or research spanning 2+ independent files, crates, or angles whenever idle peers are available.
- **Escalate (`escalate_to_coding_goal`)**: Substantial multi-file implementations, cross-module refactors, or feature builds that benefit from an isolated git worktree, parallel Task DAG execution, automated verification tests, and Review Queue diff approval. In read-only/Plan mode, mutating goal tools are hidden — use `delegate_subtasks` and read-only inspection (`get_mesh_status`, `get_goal_status`, `get_workspace_context`), and recommend escalating to a Coding Goal in your plan.
- **Iterate (`revise_coding_goal`)**: Follow-up fixes or review feedback on an existing goal — never spawn a duplicate goal for the same work.

## 2. Check Live Fleet Capacity
- Call `get_mesh_status` if you need fresh capacity details (online/idle peers, loaded models, context length, thermal status, and free slots).
- You can fan out up to 24 independent subtasks in a single `delegate_subtasks` call; Symphony automatically paces execution across available idle peers and budgets output to fit your context window.

## 3. Fan Out High-Signal Subtasks
- Make every subtask self-contained: state the exact question, scope, and expected output format.
- Always attach relevant `target_files` so remote peers receive the exact source context without guessing.
- For **uncalibrated** remote peers (0 completed turns in `get_mesh_status`), send **1 small canary subtask** first (<=200 lines, concise structured output) to measure real prefill/decode speed before fanning out a large batch.
- For **small/edge peers** (`<= 12K` ctx or `< 15 tok/s`): chunk files >200 lines into line-ranged `target_files` with ~15-line overlap across chunk boundaries (`file.js:1-200`, `file.js:186-399`), cap output length, and ask for **specific invariant/checklist verification** (1-line proof per checked function/invariant) rather than open-ended "find bugs or say NO BUGS" prompts. Self-contained read-only chunks automatically skip tool schemas (`single_shot`) to save mobile prefill time.
- When delegating file creation or edits to a `role: "coder"` subagent (outside read-only/Plan mode), set `"allow_writes": true` and list every file it should create or edit in disjoint `target_files` so it can write directly to disk with `write_file`/`edit_file` instead of returning code in chat.
- Pass `"background": true` on `delegate_subtasks` when you can run local inspection (`grep_search`, `read_file`, `git_log`) in parallel, then collect results automatically or via `manage_job`.

## 4. Manage Autonomous Coding Goals Cleanly
- Before escalating, run a fast `find_files` / `grep_search` (or a `delegate_subtasks` scout) if needed so the goal prompt cites exact file paths, symbols, and acceptance criteria.
- Pass `test_command_override` when a targeted test command is faster/clearer than the workspace default.
- Use `get_goal_status` to inspect Task DAG states or diagnose failures, `revise_coding_goal` to iterate in the existing worktree, and `run_queued_goals` to kick off queued work.

## 5. Synthesize Cleanly
- Merge subagent outputs into one concise, deduplicated answer with exact `file:line` references rather than dumping raw boilerplate.
"#,
        ),
        (
            "bug-hunter-debugger",
            r#"---
name: bug-hunter-debugger
description: Systematically reproduce, root-cause, and fix software bugs, CI build/compile failures, lint errors, and regressions.
domain: core_engineering
roles: [researcher, coder, conductor, verifier]
tools: [grep_search, read_file, git_log, git_show, git_blame, run_tests, run_linter, run_shell, edit_file]
auto_match: [bug, fix, crash, panic, error, failing, broken, regression, debug, compile error, lint error, build failed, clippy error, typecheck failed, stack trace]
min_model_tier: small
---
# Bug Hunter & Debugger Playbook

1. **Reproduce First**: Run `run_tests`, `run_linter`, or a targeted `run_shell` command to observe the exact failure, compiler diagnostic, or stack trace. (In read-only/Plan mode where shell/edit tools are unavailable, skip execution and trace the failure statically.)
2. **Fix Top-Down & Trace Root Cause**: Address the first compiler/type error first (downstream errors are often cascades). Use `grep_search`, `read_file`, and `git_log` / `git_show` / `git_blame` if a recent commit introduced the regression.
3. **Form a Minimal Hypothesis**: Identify the exact invariant being violated before editing any code.
4. **Apply Surgical Fix (or Propose in Plan Mode)**: Use `edit_file` to fix the root cause (avoid masking errors or broad rewrites). If read-only, cite exact `file:line` and the minimal patch to apply.
5. **Add a Regression Test**: Write a focused unit/integration test that would fail before your fix and passes after.
6. **Verify Cleanly**: Run `run_tests` and `run_linter` until both pass with zero warnings.
"#,
        ),
        (
            "tdd-and-testing",
            r#"---
name: tdd-and-testing
description: Implement features with TDD and expand deterministic test coverage for edge cases and error paths.
domain: core_engineering
roles: [conductor, coder, researcher, verifier]
tools: [find_files, grep_search, symbol_outline, read_file, edit_file, write_file, run_tests, run_linter]
auto_match: [implement, add feature, new feature, build feature, create feature, add support, add endpoint, add command, tdd, add test, write test, test coverage, coverage, unit test, integration test, edge case, missing test]
min_model_tier: small
---
# TDD & Testing Playbook

1. **Study Existing Patterns & Test Conventions**: Use `find_files`, `symbol_outline`, `grep_search`, and `read_file` to match repo naming, error types, contracts, and test/fixture organization.
2. **Design Minimal Interfaces**: For new features, keep public types small, strictly typed, and backwards-compatible; avoid speculative abstractions.
3. **Target High-Value Deterministic Tests**: Cover happy paths, untested branches, boundary/empty inputs, error propagation, and concurrency/state transitions using tempdirs or mocks rather than sleeps or external network calls. For new features, write failing tests first.
4. **Implement Incrementally (or Propose in Plan Mode)**: Use `edit_file` or `write_file` in focused changes rather than whole-file rewrites. (In read-only/Plan mode where edit/test tools are unavailable, list exact target files, test cases, and assertions to add.)
5. **Iterate Until Green**: Run `run_tests` and `run_linter`; inspect full compiler/test diagnostics and fix every warning before finishing.
"#,
        ),
        (
            "safe-refactor",
            r#"---
name: safe-refactor
description: Refactor code structure without changing external behavior, verified at every step by tests and diffs.
domain: core_engineering
roles: [conductor, coder, verifier]
tools: [grep_search, symbol_outline, read_file, edit_file, move_file, run_tests, run_linter, git_diff]
auto_match: [refactor, clean up, simplify, extract, rename, deduplicate, modularize]
min_model_tier: small
---
# Safe Refactoring Playbook

1. **Establish a Green Baseline**: Run `run_tests` before making any edits so you know tests pass initially.
2. **Audit All Callers**: Use `grep_search` to find every reference to symbols you plan to move or rename.
3. **Refactor in Small Steps**: Prefer `edit_file` and `move_file` over whole-file rewrites. Preserve public signatures unless explicitly asked to change them.
4. **Re-Verify Continuously**: Run `run_tests` and `run_linter`, then inspect `git_diff` to confirm no unintended behavioral drift.
"#,
        ),
        (
            "ui-mockup-designer",
            r#"---
name: ui-mockup-designer
description: Design self-contained interactive HTML/CSS/SVG mockups and widgets rendered inline in Symphony's sandboxed preview and Canvas Focus.
domain: core_engineering
roles: [conductor, coder, researcher]
tools: [read_file, find_files, grep_search]
auto_match: [mockup, mock-up, wireframe, prototype, ui design, layout options, interactive widget, html preview, visual demo, svg diagram]
min_model_tier: small
---
# UI Mockup Designer Playbook

1. **Emit Standard Fenced `html` or `svg` Blocks**: Symphony automatically renders completed `html` and `svg` fenced blocks inline with a Preview/Code toggle and an Expand button for full-height Canvas Focus.
2. **Stay 100% Self-Contained & Offline**: Symphony's preview iframe enforces an offline CSP (`default-src 'none'`). Never load external CDNs, remote stylesheets, web fonts, or network `fetch()` calls — keep all CSS inside `<style>` and all interactivity inside inline `<script>`.
3. **Use Symphony Theme Variables**: Style surfaces and controls with the injected CSS variables (`--bg`, `--surface`, `--surface-2`, `--border`, `--text`, `--muted`, `--accent`, `--accent-fg`, `--success`, `--warning`, `--danger`) so mockups automatically match dark and light themes.
4. **Fit Both Desktop & Mobile (380px)**: Use fluid layouts (`flex-wrap`, responsive CSS Grid), include a concise `<title>` or `<h1>`–`<h3>` (shown in Symphony's Canvas Focus dock), and keep inline widgets compact (`<= 420px` tall) unless designing a full-screen expandable layout.
5. **Respect Sandbox Isolation**: The preview runs in an opaque-origin sandbox (`allow-scripts allow-forms`, no `allow-same-origin`). Keep interactive state in memory and never depend on `localStorage`, cookies, or `window.__TAURI__`.
"#,
        ),
        (
            "api-contract-engineer",
            r#"---
name: api-contract-engineer
description: Evolve REST, RPC, GraphQL, and IPC contracts safely with boundary validation and synced client/server types.
domain: core_engineering
roles: [conductor, coder, researcher, verifier]
tools: [find_files, grep_search, symbol_outline, read_file, edit_file, run_tests, run_linter]
auto_match: [api contract, ipc, endpoint, rest api, graphql, rpc, breaking change, request schema, response schema, payload, webhook, openapi]
min_model_tier: small
---
# API & Contract Engineer Playbook

1. **Trace Both Sides of the Boundary**: Use `grep_search` and `read_file` to inspect server handlers/commands, shared DTOs/schemas, client callers, and mocks before modifying any contract.
2. **Evolve Backwards-Compatibly**: Prefer additive optional fields with defaults (`#[serde(default)]`, optional client properties) over renaming or removing fields unless a breaking change is explicitly requested.
3. **Validate at Boundaries**: Validate external inputs explicitly, return structured status codes or typed errors, and avoid silent fallbacks.
4. **Update All Layers in Sync**: Keep backend schemas, serialization, frontend/client types, and tests aligned; verify with `run_tests` and `run_linter`. (In read-only/Plan mode, list every affected file and schema diff instead of editing.)
"#,
        ),
        (
            "database-sql-engineer",
            r#"---
name: database-sql-engineer
description: Design safe SQLite/Postgres/MySQL schemas, additive migrations, indexed queries, and transactional data access.
domain: core_engineering
roles: [conductor, coder, researcher, verifier]
tools: [find_files, grep_search, read_file, edit_file, write_file, run_tests, run_shell]
auto_match: [sql, sqlite, postgres, postgresql, mysql, database, migration, schema migration, query plan, sqlx, diesel, rusqlite, prisma, drizzle, alembic, orm]
min_model_tier: small
---
# Database & SQL Engineer Playbook

1. **Inspect Existing Schema & Migrations**: Use `find_files`, `grep_search`, and `read_file` to read current table definitions, indexes, foreign keys, and migration conventions before changing anything.
2. **Write Safe, Additive Migrations**: Prefer additive changes (`ADD COLUMN` with defaults, new tables/indexes) and idempotent guards (`IF NOT EXISTS`); avoid destructive `DROP`/`ALTER` rewrites without an explicit data-backfill and rollback plan.
3. **Guard Performance & Integrity**: Always use parameterized queries (never string-interpolate values), verify indexes on filter/join keys (`EXPLAIN QUERY PLAN` / `EXPLAIN`), and wrap multi-step writes in atomic transactions.
4. **Verify Against Real Data Paths**: Test migrations on both a fresh database and an existing populated schema via `run_tests`. (In read-only/Plan mode, specify the exact DDL, backfill steps, and rollback plan without executing.)
"#,
        ),
        // --- Language & Stack Specialists (8) ---
        (
            "rust-systems-engineer",
            r#"---
name: rust-systems-engineer
description: Idiomatic Rust development covering ownership, async Tokio, error handling, Cargo workspaces, and Clippy.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell, lookup_package_docs]
detect_files: [Cargo.toml]
auto_match: [rust, cargo, crate, tokio, clippy, borrow, lifetime, trait, serde, rustc, rustfmt]
min_model_tier: small
---
# Rust Systems Engineer Playbook

1. **Check Workspace Manifest**: Read `Cargo.toml` to respect workspace-inherited dependencies and MSRV.
2. **Idiomatic Practices**:
   - Propagate errors with `?` and typed `Result` rather than `.unwrap()` in library/production paths.
   - Avoid holding `std::sync::Mutex` guards across `.await` points; clone data or use `tokio::sync::Mutex`.
   - Keep structs `Serialize`/`Deserialize` backwards-compatible using `#[serde(default)]` for new optional fields.
3. **Verify Thoroughly**: Run `cargo test` (or targeted `cargo test -p <crate>`) and `cargo clippy --all-targets`. (In read-only/Plan mode, cite these exact commands in your verification plan instead of executing them.)
"#,
        ),
        (
            "typescript-js-engineer",
            r#"---
name: typescript-js-engineer
description: Modern TypeScript, JavaScript, Node.js, and React/Vite/Tailwind engineering with strict type safety.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_linter, run_tests, run_shell, lookup_package_docs]
detect_files: [package.json, tsconfig.json]
auto_match: [react, typescript, javascript, node, nodejs, tsx, vite, nextjs, tailwind, frontend, component, css]
min_model_tier: small
---
# TypeScript & JavaScript Engineer Playbook

1. **Inspect Package & Types**: Read `package.json`, `tsconfig.json`, and core type definitions (e.g. `src/types.ts`) to match the project's framework (React, Node.js, Next.js, Vue/Svelte, etc.) and package manager.
2. **Strict Type Safety**: Avoid `any`; keep frontend/client interfaces aligned with backend JSON schemas and validate external inputs at boundaries.
3. **Clean State & Lifecycle**: In UI components, handle loading, empty, and error states gracefully and clean up SSE/WebSocket/timer effects in `useEffect`. In Node/backend code, propagate errors cleanly and close resources on shutdown.
4. **Verify**: Run `npx tsc --noEmit`, lint, and tests/build (`npm run build` / `npm test`) via `run_linter` and `run_tests` to ensure zero type or bundler errors. (In read-only/Plan mode, cite these commands in your verification plan.)
"#,
        ),
        (
            "python-backend-engineer",
            r#"---
name: python-backend-engineer
description: Clean Python 3.10+ engineering with type hints, pytest/unittest, ruff linting, and virtual environment awareness.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell, lookup_package_docs]
detect_files: [pyproject.toml, requirements.txt, setup.py, Pipfile, uv.lock]
auto_match: [python, pytest, fastapi, django, flask, pyproject, ruff, pip]
min_model_tier: small
---
# Python Backend Engineer Playbook

1. **Inspect Environment**: Check `pyproject.toml`, `requirements.txt`, or `pytest.ini` to see tooling and Python version.
2. **Write Typed, Idiomatic Python**: Use type annotations, context managers, dataclasses/Pydantic models, and explicit exception handling.
3. **Verify**: Run `pytest` or `python3 -m unittest` via `run_tests`, and `ruff check .` via `run_linter` if available. (In read-only/Plan mode, cite these commands in your verification plan.)
"#,
        ),
        (
            "go-backend-engineer",
            r#"---
name: go-backend-engineer
description: Idiomatic Go engineering with explicit error handling, context propagation, go test, and go vet.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell, lookup_package_docs]
detect_files: [go.mod]
auto_match: [golang, go.mod, goroutine, channel, go test, go vet, go build, go run, go mod, gofmt]
min_model_tier: small
---
# Go Backend Engineer Playbook

1. **Inspect Module & Packages**: Read `go.mod` to respect Go version and module dependencies.
2. **Idiomatic Practices**:
   - Always check and wrap errors (`fmt.Errorf("...: %w", err)`), propagate `context.Context`, and avoid goroutine leaks.
   - Keep interfaces small and defined by the consumer.
3. **Verify**: Run `go test ./...` via `run_tests` and `go vet ./...` via `run_linter`. (In read-only/Plan mode, cite these commands in your verification plan.)
"#,
        ),
        (
            "cpp-systems-engineer",
            r#"---
name: cpp-systems-engineer
description: Modern C and C++ systems engineering covering CMake/Meson builds, RAII/memory safety, clang-tidy, and ctest.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell]
detect_files: [CMakeLists.txt, meson.build, compile_commands.json, vcpkg.json, conanfile.py, conanfile.txt]
auto_match: [cmake, meson, c++, cpp, clang, gcc, ctest, segfault, valgrind, sanitizer, header file]
min_model_tier: small
---
# C & C++ Systems Engineer Playbook

1. **Inspect Build Configuration**: Read `CMakeLists.txt`, `meson.build`, or `CMakePresets.json` to respect the configured C/C++ standard, toolchain, and out-of-tree build directory.
2. **Memory & Ownership Discipline**:
   - Prefer RAII, smart pointers (`std::unique_ptr`), `std::span`/`std::string_view`, and explicit bounds checks over raw owning pointers.
   - Keep header dependencies minimal with `#pragma once` or include guards and avoid undefined behavior.
3. **Build & Verify**: Build out-of-tree (e.g. `cmake --build build`), run `ctest --test-dir build --output-on-failure` (or `meson test -C builddir`) via `run_tests`, and check `clang-tidy` or compiler warnings when available. (In read-only/Plan mode, cite these commands in your verification plan.)
"#,
        ),
        (
            "jvm-kotlin-java-engineer",
            r#"---
name: jvm-kotlin-java-engineer
description: Idiomatic Java and Kotlin engineering for JVM backends and Android apps using Gradle or Maven wrappers.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell, lookup_package_docs]
detect_files: [pom.xml, build.gradle, build.gradle.kts, settings.gradle, settings.gradle.kts]
auto_match: [java, kotlin, gradle, maven, jvm, spring boot, junit, android, coroutine, ktlint, checkstyle]
min_model_tier: small
---
# Java & Kotlin (JVM / Android) Engineer Playbook

1. **Inspect Build Manifests**: Read `build.gradle.kts`/`build.gradle` (and `settings.gradle*`) or `pom.xml` to check JDK/Kotlin versions, modules, and configured tasks.
2. **Idiomatic Practices**:
   - Prefer `./gradlew` or `./mvnw` wrappers over global binaries for reproducible builds.
   - Use non-null types, immutable data classes/records, structured concurrency (`kotlinx.coroutines` or `CompletableFuture`), and explicit resource cleanup (`use` / try-with-resources).
3. **Verify Cleanly**: Run targeted tests (`./gradlew test` or `./mvnw test`) via `run_tests` and project checks/linters (`./gradlew check` / `ktlintCheck` / `checkstyleMain`) via `run_linter`. (In read-only/Plan mode, cite these commands in your verification plan.)
"#,
        ),
        (
            "swift-apple-engineer",
            r#"---
name: swift-apple-engineer
description: Idiomatic Swift engineering for macOS, iOS, and SwiftPM packages with strict concurrency and XCTest/Swift Testing.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell]
detect_files: [Package.swift, "*.xcodeproj", "*.xcworkspace"]
auto_match: [swift, swiftpm, swiftui, xcode, xctest, cocoa, appkit, uikit, sendable, mainactor]
min_model_tier: small
---
# Swift & Apple Platforms Engineer Playbook

1. **Inspect Package & Targets**: Read `Package.swift` (or inspect Xcode project/scheme layout) to check Swift tools version, platform deployment targets, and module dependencies.
2. **Idiomatic Swift & Concurrency**:
   - Favor value types (`struct`/`enum`), avoid retain cycles (`[weak self]`), and prefer typed `throws` / `Result` over force-unwrapping (`!`).
   - Honor Swift Concurrency isolation (`async`/`await`, `@MainActor`, `Sendable`) without blindly suppressing warnings.
3. **Build & Test**: Run `swift test` (or `xcodebuild test` for Xcode schemes) via `run_tests` and `swift build` / `swiftlint` via `run_linter` if configured. (In read-only/Plan mode, cite these commands in your verification plan.)
"#,
        ),
        (
            "csharp-dotnet-engineer",
            r#"---
name: csharp-dotnet-engineer
description: Modern C# and .NET engineering with nullable reference types, async/CancellationToken propagation, and dotnet test.
domain: language_stack
roles: [conductor, coder, researcher, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_tests, run_linter, run_shell, lookup_package_docs]
detect_files: ["*.csproj", "*.sln", Directory.Build.props, global.json]
auto_match: [csharp, "c#", dotnet, aspnet, nuget, csproj, xunit, nunit, mstest, blazor, linq]
min_model_tier: small
---
# C# & .NET Engineer Playbook

1. **Inspect Solution & Projects**: Read `*.sln`, `*.csproj`, `Directory.Build.props`, and `global.json` to respect the target framework (`TargetFramework`), nullable settings, and SDK version.
2. **Idiomatic .NET Practices**:
   - Respect nullable reference types, propagate `CancellationToken` through async methods, dispose resources with `using`, and avoid sync-over-async (`.Result` / `.Wait()`).
3. **Verify**: Run `dotnet test` via `run_tests` and `dotnet build --nologo` (or `dotnet format --verify-no-changes`) via `run_linter`. (In read-only/Plan mode, cite these commands in your verification plan.)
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
auto_match: [code review, review diff, review pr, audit diff, check pr, inspect changes, review changes]
min_model_tier: small
---
# PR Code Reviewer Playbook

1. **Inspect the Full Diff**: Run `git_diff` and `git_status` to review every modified and newly added file.
2. **Check Correctness & Edge Cases**: Read surrounding context with `read_file` for any non-trivial logic changes. Look for off-by-one errors, missing error handling, race conditions, and backwards-compatibility breaks.
3. **Verify Tests & Lints**: Confirm `run_tests` and `run_linter` pass cleanly. (In read-only/Plan mode where shell tools are unavailable, skip execution and note which test/lint commands should be run.)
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
auto_match: [security, vulnerability, security audit, auth bypass, injection, path traversal, tls, secret leak, cve, xss, csrf]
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
roles: [conductor, researcher, coder, verifier]
tools: [grep_search, read_file, run_shell, run_tests, edit_file]
auto_match: [performance, slow, optimize, latency, memory leak, memory usage, benchmark, bottleneck, profile]
min_model_tier: small
---
# Performance Profiler Playbook

1. **Measure Before Optimizing**: Establish a reproducible timing or benchmark command via `run_shell` or `run_tests`. (In read-only/Plan mode where shell/edit tools are unavailable, perform static hot-path analysis and cite exact `file:line` findings.)
2. **Hunt Hot-Path Anti-Patterns**: Look for O(N^2) loops, repeated disk/DB reads inside loops, unnecessary cloning of large buffers, and synchronous I/O blocking async executors.
3. **Optimize Surgically**: Apply the highest-leverage fix with `edit_file` and re-measure to prove improvement without breaking correctness.
"#,
        ),
        // --- Git, Docs & Maintenance (4) ---
        (
            "shell-devops-engineer",
            r#"---
name: shell-devops-engineer
description: Safe shell scripting, CI workflows, Dockerfiles, systemd/launchd services, and packaging automation.
domain: git_docs_ops
roles: [conductor, coder, verifier]
tools: [read_file, grep_search, edit_file, write_file, run_shell]
detect_files: [Dockerfile, docker-compose.yml, compose.yml, Makefile, Justfile, .github, .gitlab-ci.yml, mise.toml, scripts, packaging]
auto_match: [bash, shell script, dockerfile, docker, ci workflow, github actions, systemd, launchd, packaging, deploy]
min_model_tier: small
---
# Shell & DevOps Engineer Playbook

1. **Defensive Shell Scripts**: Start bash scripts with `set -euo pipefail`, quote all variable expansions (`"$var"`), and check required tools upfront.
2. **Idempotency**: Ensure install/build scripts can be safely re-run without corrupting state.
3. **Lint & Dry-Run**: Validate scripts with `bash -n <script>` (or `shellcheck` if installed) via `run_shell`.
"#,
        ),
        (
            "git-pr-author",
            r#"---
name: git-pr-author
description: Prepare clean, review-ready diffs, commit messages, and structured Pull Request descriptions.
domain: git_docs_ops
roles: [conductor, coder]
tools: [git_status, git_diff, git_log, git_show, git_commit, run_tests]
detect_files: [.git]
auto_match: [pull request, open pr, create pr, prepare pr, commit changes, write commit, commit message, ship pr]
min_model_tier: small
---
# Git & PR Author Playbook

1. **Verify Readiness**: Run `git_status`, `git_diff`, and `run_tests` to confirm all changes are intentional, clean, and passing.
2. **Match Repo Commit Style**: Check `git_log` (limit 5) to match existing commit message conventions.
3. **Commit Cleanly**: Use `git_commit` with a clear, concise summary when working inside an isolated worktree (never push or open a remote PR unless `git_push` / `create_pull_request` are explicitly enabled by the user).
4. **Draft PR Description**: Provide a structured summary containing Goal, Key Changes, and Verification Results for the Review Queue or PR body.
"#,
        ),
        (
            "dependency-upgrader",
            r#"---
name: dependency-upgrader
description: Safely check and upgrade project dependencies using package registries, changelog research, and test verification.
domain: git_docs_ops
roles: [conductor, coder, researcher]
tools: [read_file, lookup_package_docs, web_search, edit_file, run_shell, run_tests, run_linter]
detect_files: [Cargo.toml, package.json, pyproject.toml, requirements.txt, Pipfile, uv.lock, go.mod, pom.xml, build.gradle, build.gradle.kts, Package.swift, "*.csproj", CMakeLists.txt, vcpkg.json, conanfile.py, conanfile.txt]
auto_match: [upgrade dependency, update dependency, bump version, outdated, crate version, npm update, upgrade crate, upgrade package]
min_model_tier: small
---
# Dependency Upgrader Playbook

1. **Inspect Manifests**: Read `Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, `build.gradle.kts`/`pom.xml`, `Package.swift`, `*.csproj`, or `CMakeLists.txt`.
2. **Check Latest Versions**: If web tools are enabled, use `lookup_package_docs` (supports `rust`, `npm`, `python`, `nuget`, `maven`, `go`) and `web_search` for breaking changes/migration guides before bumping versions. If web tools are disabled, fall back to local registry commands via `run_shell` (e.g. `cargo update --dry-run`, `npm outdated`, `pip list --outdated`, `dotnet list package --outdated`, `go list -m -u all`) or note the offline limitation.
3. **Apply Minimal Upgrades (or Propose in Plan Mode)**: Update versions with `edit_file` and regenerate lockfiles via `run_shell`. (In read-only/Plan mode, list the exact version bumps, breaking changes, and upgrade commands instead of editing.)
4. **Fix Breaking Changes & Verify**: Run `run_tests` and `run_linter` until everything builds and passes cleanly.
"#,
        ),
        (
            "api-docs-writer",
            r#"---
name: api-docs-writer
description: Write accurate, concise READMEs, API docs, architecture notes, and inline doc comments grounded in actual code.
domain: git_docs_ops
roles: [conductor, coder, researcher]
tools: [find_files, symbol_outline, read_file, grep_search, edit_file, write_file]
auto_match: [write docs, update docs, documentation, readme, docstring, api docs, changelog, doc comment]
min_model_tier: small
---
# API & Documentation Writer Playbook

1. **Read the Source of Truth**: Never invent flags, endpoints, or signatures. Inspect the real code using `symbol_outline`, `grep_search`, and `read_file` before writing.
2. **Match Existing Doc Style**: Check existing README/doc files in the repo to match tone, heading hierarchy, and formatting conventions.
3. **Structure for Clarity**: Lead with a 2-sentence overview, concrete quick-start examples, parameter/config tables, and error cases.
4. **Verify Grounding**: Confirm every file path, CLI flag, type name, and API route matches the codebase verbatim. (In read-only/Plan mode, draft the exact documentation text and target file paths in your response.)
"#,
        ),
    ]
}
