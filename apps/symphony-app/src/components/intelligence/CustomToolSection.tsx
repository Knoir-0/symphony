import { useMemo, type ReactNode } from "react";
import { Loader2, Play } from "lucide-react";
import type { CustomToolDocument, JsToolExecutionResult } from "../../types";
import { MetaTag } from "../ui/Badge";

const JS_KEYWORDS = new Set([
  "async",
  "await",
  "break",
  "case",
  "catch",
  "class",
  "const",
  "continue",
  "default",
  "else",
  "export",
  "false",
  "finally",
  "for",
  "from",
  "function",
  "if",
  "import",
  "in",
  "let",
  "new",
  "null",
  "of",
  "return",
  "static",
  "super",
  "switch",
  "this",
  "throw",
  "true",
  "try",
  "typeof",
  "undefined",
  "var",
  "void",
  "while",
  "yield",
]);

const JS_TOKEN_REGEX =
  /(\/\/[^\n]*|\/\*[\s\S]*?\*\/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\b\d+(?:\.\d+)?\b|\b[A-Za-z_][A-Za-z0-9_]*\b)/g;

export function highlightJsTokens(code: string): ReactNode {
  if (code.length > 32_000) {
    return code;
  }
  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let keyIdx = 0;
  JS_TOKEN_REGEX.lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = JS_TOKEN_REGEX.exec(code)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(code.slice(lastIndex, match.index));
    }
    const token = match[0];
    let cls: string | null = null;
    if (token.startsWith("//") || token.startsWith("/*")) {
      cls = "text-zinc-500 italic";
    } else if (
      token.startsWith('"') ||
      token.startsWith("'") ||
      token.startsWith("`")
    ) {
      cls = "text-amber-300";
    } else if (/^\d/.test(token)) {
      cls = "text-rose-300";
    } else if (JS_KEYWORDS.has(token)) {
      cls = "text-violet-300";
    } else if (/^[A-Z][A-Za-z0-9_]*$/.test(token)) {
      cls = "text-emerald-300";
    }
    if (cls) {
      nodes.push(
        <span key={keyIdx++} className={cls}>
          {token}
        </span>,
      );
    } else {
      nodes.push(token);
    }
    lastIndex = match.index + token.length;
  }

  if (lastIndex < code.length) {
    nodes.push(code.slice(lastIndex));
  }
  if (code.endsWith("\n")) {
    nodes.push(" ");
  }
  return nodes;
}

export interface CustomToolTemplate {
  name: string;
  summary: string;
  source: string;
  sampleArgs: string;
}

export const CUSTOM_TOOL_STARTER_TEMPLATES: ReadonlyArray<CustomToolTemplate> =
  [
    {
      name: "parse_semver_diff",
      summary: "read · pure compute",
      source: `// Pure compute custom tool (no I/O permissions required)
export const tool = {
  name: "parse_semver_diff",
  description: "Compare two semver strings and report bump type (major, minor, patch).",
  permissions: ["read"],
  roles: ["conductor", "coder", "verifier"],
  parameters: {
    type: "object",
    properties: {
      from: { type: "string", description: "Current version (e.g. 1.2.3)" },
      to: { type: "string", description: "Target version (e.g. 2.0.0)" }
    },
    required: ["from", "to"]
  }
};

export function run(args, ctx) {
  const parse = (v) => String(v || "0.0.0").replace(/^v/, "").split(".").map(Number);
  const [a1, a2, a3] = parse(args.from);
  const [b1, b2, b3] = parse(args.to);
  const bump = b1 !== a1 ? "major" : b2 !== a2 ? "minor" : b3 !== a3 ? "patch" : "none";
  ctx.log("Compared " + args.from + " -> " + args.to + ": " + bump);
  return { from: args.from, to: args.to, bump };
}
`,
      sampleArgs: `{\n  "from": "1.4.2",\n  "to": "2.0.0"\n}`,
    },
    {
      name: "github_issue_summary",
      summary: "network · ctx.fetch",
      source: `// Network-enabled custom tool using ctx.fetch
export const tool = {
  name: "github_issue_summary",
  description: "Fetch a public GitHub issue title, state, and labels via ctx.fetch.",
  permissions: ["network"],
  roles: ["conductor", "coder", "researcher"],
  parameters: {
    type: "object",
    properties: {
      repo: { type: "string", description: "owner/repo" },
      number: { type: "number", description: "Issue number" }
    },
    required: ["repo", "number"]
  }
};

export function run(args, ctx) {
  const res = ctx.fetch(
    "https://api.github.com/repos/" + args.repo + "/issues/" + args.number,
    { headers: { Accept: "application/vnd.github+json" } }
  );
  const data = JSON.parse(res.body);
  ctx.log("HTTP " + res.status + " for " + args.repo + "#" + args.number);
  return {
    title: data.title,
    state: data.state,
    labels: (data.labels || []).map((l) => l.name)
  };
}
`,
      sampleArgs: `{\n  "repo": "tauri-apps/tauri",\n  "number": 1000\n}`,
    },
    {
      name: "todo_audit",
      summary: "read · ctx.fs",
      source: `// Workspace-confined filesystem custom tool
export const tool = {
  name: "todo_audit",
  description: "Count TODO/FIXME markers across workspace source files.",
  permissions: ["read"],
  roles: ["conductor", "coder", "verifier"],
  parameters: {
    type: "object",
    properties: {
      dir: { type: "string", description: "Relative directory to scan", default: "src" }
    }
  }
};

export function run(args, ctx) {
  const dir = args.dir || ".";
  const files = ctx.fs.list(dir);
  let count = 0;
  for (const f of files) {
    const text = ctx.fs.read(f);
    const matches = text.match(/TODO|FIXME/g);
    if (matches) count += matches.length;
  }
  ctx.log("Scanned " + files.length + " files in " + dir);
  return { scannedFiles: files.length, markers: count };
}
`,
      sampleArgs: `{\n  "dir": "."\n}`,
    },
  ];

export function HighlightedJsEditor({
  id,
  value,
  onChange,
  rows = 18,
  activeBorder = false,
}: {
  id: string;
  value: string;
  onChange: (next: string) => void;
  rows?: number;
  activeBorder?: boolean;
}) {
  const highlighted = useMemo(() => highlightJsTokens(value), [value]);

  return (
    <div
      className={`relative grid rounded-xl bg-zinc-950 border ${
        activeBorder ? "border-violet-500/60" : "border-zinc-700"
      } focus-within:border-violet-500 focus-within:ring-1 focus-within:ring-violet-500/30 overflow-hidden`}
    >
      <pre
        aria-hidden="true"
        className="col-start-1 row-start-1 m-0 p-3.5 font-mono text-xs leading-relaxed text-zinc-200 whitespace-pre-wrap break-words pointer-events-none select-none"
      >
        {highlighted}
      </pre>
      <textarea
        id={id}
        rows={rows}
        spellCheck={false}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="col-start-1 row-start-1 m-0 p-3.5 w-full font-mono text-xs leading-relaxed bg-transparent text-transparent caret-zinc-100 whitespace-pre-wrap break-words resize-y focus:outline-none z-10"
      />
    </div>
  );
}

export function HighlightedJsPre({ code }: { code: string }) {
  const highlighted = useMemo(() => highlightJsTokens(code), [code]);
  return (
    <pre className="rounded-xl border border-zinc-800/90 bg-zinc-950 p-3.5 font-mono text-xs text-zinc-200 overflow-x-auto leading-relaxed">
      {highlighted}
    </pre>
  );
}

export function CustomToolCreateView({
  draftSource,
  onChangeDraft,
  onApplyTemplate,
  onCancel,
  onSave,
  saving,
}: {
  draftSource: string;
  onChangeDraft: (next: string) => void;
  onApplyTemplate: (tpl: CustomToolTemplate) => void;
  onCancel: () => void;
  onSave: () => void;
  saving: boolean;
}) {
  return (
    <form
      id="custom-tool-editor-form"
      onSubmit={(e) => {
        e.preventDefault();
        onSave();
      }}
      className="max-w-3xl mx-auto space-y-5 pb-4"
    >
      {/* Starter Templates (matches PLAYBOOK_STARTER_TEMPLATES) */}
      <div className="space-y-2">
        <div className="text-xs font-medium text-zinc-400 px-0.5">
          Start from a template
        </div>
        <div className="flex sm:grid sm:grid-cols-3 gap-2.5 overflow-x-auto no-scrollbar pb-1 sm:pb-0">
          {CUSTOM_TOOL_STARTER_TEMPLATES.map((tpl) => (
            <button
              key={tpl.name}
              type="button"
              onClick={() => onApplyTemplate(tpl)}
              className="group w-56 sm:w-auto shrink-0 rounded-xl border border-zinc-800 bg-zinc-900/50 hover:border-violet-500/45 hover:bg-zinc-900/80 p-3.5 text-left transition space-y-1"
            >
              <div className="font-mono text-xs font-semibold text-zinc-100 group-hover:text-violet-200 transition truncate">
                {tpl.name}
              </div>
              <div className="text-[0.6875rem] font-mono text-zinc-500">
                {tpl.summary}
              </div>
            </button>
          ))}
        </div>
      </div>

      {/* 1. Unboxed Hero + Inline Save/Cancel */}
      <div className="flex flex-col sm:flex-row sm:items-start sm:justify-between gap-3 sm:gap-4">
        <div className="min-w-0 flex-1 space-y-1.5">
          <div className="h-7 flex items-center gap-2">
            <span className="text-xs font-mono text-zinc-400">
              custom · global · .js
            </span>
            <MetaTag tone="violet">custom</MetaTag>
          </div>
          <div className="min-h-[36px] flex items-center">
            <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 leading-snug">
              New Custom Tool
            </h2>
          </div>
        </div>

        <div className="hidden sm:flex items-center gap-2 shrink-0 sm:pt-7">
          <button
            type="button"
            onClick={onCancel}
            className="h-9 px-3.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={saving}
            className="inline-flex items-center gap-1.5 h-9 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {saving && (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            )}
            Create Tool
          </button>
        </div>
      </div>

      {/* 2. Source (.js) Editor Card */}
      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
        <div className="px-4 py-3 border-b border-zinc-800/80 flex items-center justify-between gap-2">
          <span className="text-xs font-semibold text-zinc-400">
            Source (.js)
          </span>
          <span className="font-mono text-[0.6875rem] text-zinc-500">
            Boa Sandbox · 10s cap
          </span>
        </div>
        <div className="p-4 space-y-2.5">
          <HighlightedJsEditor
            id="custom-tool-create-source"
            value={draftSource}
            onChange={onChangeDraft}
            rows={19}
          />
          <p className="text-[0.6875rem] text-zinc-500">
            Export <code className="font-mono text-zinc-300">const tool</code>{" "}
            (metadata + JSON schema) and{" "}
            <code className="font-mono text-zinc-300">function run(args, ctx)</code>.
            Available APIs: <code className="font-mono text-zinc-300">ctx.fs</code>,{" "}
            <code className="font-mono text-zinc-300">ctx.fetch</code>,{" "}
            <code className="font-mono text-zinc-300">ctx.shell</code>,{" "}
            <code className="font-mono text-zinc-300">ctx.log</code>.
          </p>
        </div>
      </section>
    </form>
  );
}

export function CustomToolSourceAndTestCards({
  customDoc,
  loadingDoc,
  isEditing,
  draftSource,
  onChangeDraft,
  testArgs,
  onChangeTestArgs,
  testResult,
  runningTest,
  onRunTest,
}: {
  customDoc: CustomToolDocument | null;
  loadingDoc: boolean;
  isEditing: boolean;
  draftSource: string;
  onChangeDraft: (next: string) => void;
  testArgs: string;
  onChangeTestArgs: (next: string) => void;
  testResult: JsToolExecutionResult | null;
  runningTest: boolean;
  onRunTest: () => void;
}) {
  return (
    <>
      {/* Source (.js) Card */}
      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
        <div className="px-4 py-3 border-b border-zinc-800/80 flex items-center justify-between gap-2">
          <span className="text-xs font-semibold text-zinc-400">
            Source (.js)
          </span>
          <span className="font-mono text-[0.6875rem] text-zinc-500">
            Boa Sandbox · 10s cap
          </span>
        </div>
        <div className="p-4">
          {loadingDoc ? (
            <div className="flex items-center gap-2 text-xs text-zinc-400 py-4">
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              Loading source…
            </div>
          ) : isEditing ? (
            <HighlightedJsEditor
              id="custom-tool-edit-source"
              value={draftSource}
              onChange={onChangeDraft}
              rows={17}
              activeBorder
            />
          ) : customDoc ? (
            <HighlightedJsPre code={customDoc.source} />
          ) : (
            <p className="text-xs text-zinc-500">
              Source file could not be loaded.
            </p>
          )}
        </div>
      </section>

      {/* Test Runner Card */}
      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <span className="text-xs font-semibold text-zinc-400">
              Test Runner
            </span>
            <span className="text-[0.6875rem] text-zinc-500 truncate">
              Runs in sandboxed Boa context
            </span>
          </div>
          <button
            type="button"
            disabled={runningTest || loadingDoc}
            onClick={onRunTest}
            className="inline-flex items-center gap-1.5 bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium px-3 py-1 rounded-full transition shrink-0"
          >
            {runningTest ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            ) : (
              <Play className="h-3 w-3" aria-hidden="true" />
            )}
            Run Test
          </button>
        </div>

        <div className="p-4 grid grid-cols-1 md:grid-cols-2 gap-3.5">
          <div className="space-y-1.5">
            <label
              htmlFor="custom-tool-test-args"
              className="text-[0.6875rem] font-medium text-zinc-400"
            >
              Arguments (JSON)
            </label>
            <textarea
              id="custom-tool-test-args"
              rows={7}
              spellCheck={false}
              value={testArgs}
              onChange={(e) => onChangeTestArgs(e.target.value)}
              className="w-full rounded-xl bg-zinc-950 border border-zinc-700 p-3 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
          </div>

          <div className="space-y-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[0.6875rem] font-medium text-zinc-400">
                Output
              </span>
              {testResult && (
                <span
                  className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border text-[0.6875rem] font-mono tabular-nums ${
                    testResult.success
                      ? "border-emerald-400/35 bg-emerald-500/15 text-emerald-300"
                      : "border-rose-400/35 bg-rose-500/15 text-rose-300"
                  }`}
                >
                  {testResult.duration_ms} ms ·{" "}
                  {testResult.success ? "ok" : "error"}
                </span>
              )}
            </div>
            <pre className="min-h-[146px] rounded-xl border border-zinc-800/80 bg-zinc-950/65 p-3 font-mono text-xs text-zinc-200 overflow-x-auto leading-relaxed">
              {testResult ? (
                testResult.success ? (
                  highlightJsTokens(testResult.output_text || "null")
                ) : (
                  <span className="text-rose-300">
                    {testResult.error || "Execution failed"}
                  </span>
                )
              ) : (
                <span className="text-zinc-500 italic">
                  // Click Run Test to execute in Boa sandbox
                </span>
              )}
            </pre>
            {testResult && testResult.logs.length > 0 && (
              <div className="rounded-lg border border-zinc-800/70 bg-zinc-950/50 px-2.5 py-1.5 font-mono text-[0.6875rem] text-zinc-400 space-y-0.5">
                {testResult.logs.map((line, idx) => (
                  <div key={idx} className="truncate">
                    ctx.log: {line}
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </section>
    </>
  );
}
