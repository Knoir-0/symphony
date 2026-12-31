import { useEffect, useMemo, useState, type FormEvent } from "react";
import type {
  FileAction,
  OrchestrationAction,
  PermissionDecision,
  PermissionMatcher,
  PermissionRule,
  PermissionRuleInput,
  PermissionScopeLevel,
  RegisteredWorkspace,
  WebAction,
} from "../../types";
import { formatPermissionMatcher } from "../orchestrate/ApprovalQueueCard";
import { SegmentedControl } from "../ui/SegmentedControl";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
} from "../../hooks/useAndroidBackHandler";

type RuleDomain = "command" | "file" | "web" | "mcp" | "orchestration";

const COMMAND_PRESETS: { label: string; program: string; argsPrefix: string }[] =
  [
    { label: "cargo test", program: "cargo", argsPrefix: "test" },
    { label: "cargo clippy", program: "cargo", argsPrefix: "clippy" },
    { label: "npm run build", program: "npm", argsPrefix: "run build" },
    { label: "pytest", program: "pytest", argsPrefix: "" },
    { label: "./gradlew test", program: "./gradlew", argsPrefix: "test" },
  ];

const FILE_ACTIONS: FileAction[] = [
  "read",
  "write",
  "edit",
  "delete",
  "move",
  "list",
  "search",
];

const WEB_ACTIONS: WebAction[] = ["search", "fetch"];
const ORCHESTRATION_ACTIONS: OrchestrationAction[] = ["status", "subagent"];

export const DECISION_BADGE_STYLES: Record<PermissionDecision, string> = {
  allow: "bg-emerald-500/15 border-emerald-400/35 text-emerald-300",
  ask: "bg-amber-500/15 border-amber-400/35 text-amber-300",
  deny: "bg-rose-500/15 border-rose-400/35 text-rose-300",
};

function isEditableDomain(kind: PermissionMatcher["kind"]): kind is RuleDomain {
  return (
    kind === "command" ||
    kind === "file" ||
    kind === "web" ||
    kind === "mcp" ||
    kind === "orchestration"
  );
}

export interface InlineRuleEditorProps {
  mode: "create" | "edit";
  initialRule?: PermissionRule | null;
  defaultScopeId: string;
  workspaces: RegisteredWorkspace[];
  saving: boolean;
  onSave: (input: PermissionRuleInput) => Promise<void>;
  onCancel: () => void;
}

export function InlineRuleEditor({
  mode,
  initialRule = null,
  defaultScopeId,
  workspaces,
  saving,
  onSave,
  onCancel,
}: InlineRuleEditorProps) {
  const initialMatcher = mode === "edit" ? (initialRule?.matcher ?? null) : null;
  const startsWithPreservedMatcher = Boolean(
    initialMatcher && !isEditableDomain(initialMatcher.kind),
  );

  const [scopeTarget, setScopeTarget] = useState<string>(() => {
    if (mode === "edit" && initialRule) {
      return initialRule.scope === "workspace" && initialRule.workspace_id
        ? initialRule.workspace_id
        : "global";
    }
    return defaultScopeId;
  });

  const [decision, setDecision] = useState<PermissionDecision>(() =>
    mode === "edit" && initialRule ? initialRule.decision : "allow",
  );

  const [preserveMatcher, setPreserveMatcher] = useState<boolean>(
    startsWithPreservedMatcher,
  );

  const [domain, setDomain] = useState<RuleDomain>(() =>
    initialMatcher && isEditableDomain(initialMatcher.kind)
      ? initialMatcher.kind
      : "command",
  );

  const [cmdProgram, setCmdProgram] = useState<string>(() =>
    initialMatcher?.kind === "command" ? initialMatcher.program : "cargo",
  );
  const [cmdArgsPrefix, setCmdArgsPrefix] = useState<string>(() =>
    initialMatcher?.kind === "command"
      ? initialMatcher.args_prefix.join(" ")
      : "test",
  );

  const [fileActions, setFileActions] = useState<FileAction[]>(() =>
    initialMatcher?.kind === "file"
      ? [...initialMatcher.actions]
      : ["write", "edit"],
  );
  const [fileGlob, setFileGlob] = useState<string>(() =>
    initialMatcher?.kind === "file" ? initialMatcher.glob : "src/**",
  );
  const [webActions, setWebActions] = useState<WebAction[]>(() =>
    initialMatcher?.kind === "web" ? [...initialMatcher.actions] : ["fetch"],
  );
  const [webDomain, setWebDomain] = useState<string>(() =>
    initialMatcher?.kind === "web"
      ? (initialMatcher.domain_glob ?? "")
      : "docs.rs",
  );
  const [mcpServer, setMcpServer] = useState<string>(() =>
    initialMatcher?.kind === "mcp" ? initialMatcher.server : "*",
  );
  const [mcpTool, setMcpTool] = useState<string>(() =>
    initialMatcher?.kind === "mcp" ? initialMatcher.tool_glob : "*",
  );
  const [orchActions, setOrchActions] = useState<OrchestrationAction[]>(() =>
    initialMatcher?.kind === "orchestration"
      ? [...initialMatcher.actions]
      : ["subagent"],
  );
  const [description, setDescription] = useState<string>(() =>
    mode === "edit" && initialRule ? (initialRule.description ?? "") : "",
  );

  // Close inline editor on Escape or Android Back
  useAndroidBackHandler(
    true,
    () => {
      onCancel();
    },
    BACK_PRIORITY.INLINE_EDITOR,
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCancel();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onCancel]);

  const toggleChip = <T extends string>(
    list: T[],
    item: T,
    setter: (next: T[]) => void,
  ) => {
    if (list.includes(item)) {
      setter(list.filter((x) => x !== item));
    } else {
      setter([...list, item]);
    }
  };

  const builtMatcher = useMemo<PermissionMatcher | null>(() => {
    if (preserveMatcher && initialMatcher) {
      return initialMatcher;
    }
    switch (domain) {
      case "command": {
        const prog = cmdProgram.trim();
        if (!prog) return null;
        const args_prefix = cmdArgsPrefix
          .trim()
          .split(/\s+/)
          .filter(Boolean);
        return { kind: "command", program: prog, args_prefix };
      }
      case "file": {
        const glob = fileGlob.trim();
        if (!glob) return null;
        return { kind: "file", actions: fileActions, glob };
      }
      case "web":
        return {
          kind: "web",
          actions: webActions,
          domain_glob: webDomain.trim() || null,
        };
      case "mcp": {
        const srv = mcpServer.trim();
        const tl = mcpTool.trim();
        if (!srv || !tl) return null;
        return { kind: "mcp", server: srv, tool_glob: tl };
      }
      case "orchestration":
        return { kind: "orchestration", actions: orchActions };
    }
  }, [
    preserveMatcher,
    initialMatcher,
    domain,
    cmdProgram,
    cmdArgsPrefix,
    fileActions,
    fileGlob,
    webActions,
    webDomain,
    mcpServer,
    mcpTool,
    orchActions,
  ]);

  const scopeLabel = useMemo(() => {
    if (scopeTarget === "global") return "Global Defaults";
    return (
      workspaces.find((w) => w.id === scopeTarget)?.name ?? "Selected workspace"
    );
  }, [scopeTarget, workspaces]);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!builtMatcher || saving) return;
    const isGlobalTarget = scopeTarget === "global";
    const effectiveScope: PermissionScopeLevel = isGlobalTarget
      ? "global"
      : "workspace";

    await onSave({
      id: mode === "edit" && initialRule ? initialRule.id : null,
      scope: effectiveScope,
      workspace_id: isGlobalTarget ? null : scopeTarget,
      matcher: builtMatcher,
      decision,
      description: description.trim() || null,
    });
  };

  return (
    <form
      onSubmit={(e) => void handleSubmit(e)}
      className="p-4 bg-violet-500/[0.06] border-l-2 border-l-violet-500 space-y-3 text-xs"
    >
      {/* Inline Editor Header */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-xs font-semibold text-zinc-100">
          {mode === "edit" ? "Edit Rule" : `New Rule in ${scopeLabel}`}
        </span>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={onCancel}
            disabled={saving}
            className="rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 px-2.5 py-1 text-xs font-medium text-zinc-300 transition disabled:opacity-50"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={saving || !builtMatcher}
            className="rounded-full bg-violet-600 hover:bg-violet-500 px-3 py-1 text-xs font-semibold text-white transition disabled:opacity-50"
          >
            {saving
              ? "Saving…"
              : mode === "edit"
                ? "Save Changes"
                : "Save Rule"}
          </button>
        </div>
      </div>

      {/* Live Preview Strip */}
      <div className="rounded-xl border border-zinc-800 bg-zinc-950/80 px-3 py-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0 flex-wrap">
          <span
            className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[0.625rem] font-mono font-semibold uppercase tracking-wide shrink-0 ${DECISION_BADGE_STYLES[decision]}`}
          >
            {decision}
          </span>
          <code className="font-mono text-xs text-zinc-100 break-all">
            {builtMatcher
              ? formatPermissionMatcher(builtMatcher)
              : "Enter a valid pattern…"}
          </code>
        </div>
        <span className="text-[0.6875rem] text-zinc-400 shrink-0">
          {scopeLabel}
        </span>
      </div>

      {/* Scope Selector (shown when editing so rules can be moved between scopes) */}
      {mode === "edit" && workspaces.length > 0 && (
        <div className="space-y-1">
          <label
            htmlFor="inline-rule-scope"
            className="text-[0.6875rem] font-medium text-zinc-400"
          >
            Applies To
          </label>
          <select
            id="inline-rule-scope"
            value={scopeTarget}
            onChange={(e) => setScopeTarget(e.target.value)}
            className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-100 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
          >
            <option value="global">Global Defaults (all workspaces)</option>
            {workspaces.map((ws) => (
              <option key={ws.id} value={ws.id}>
                Workspace · {ws.name}
              </option>
            ))}
          </select>
        </div>
      )}

      {/* Decision + Tool Domain Row */}
      <div className="grid grid-cols-1 sm:grid-cols-12 gap-3">
        <div className="sm:col-span-5 space-y-1">
          <label className="block text-[0.6875rem] font-medium text-zinc-400">
            Decision
          </label>
          <div className="grid grid-cols-3 gap-1.5">
            {(["allow", "ask", "deny"] as PermissionDecision[]).map((d) => (
              <button
                key={d}
                type="button"
                onClick={() => setDecision(d)}
                className={`rounded-full border px-2 py-1.5 text-xs font-medium capitalize transition-colors ${
                  decision === d
                    ? DECISION_BADGE_STYLES[d]
                    : "border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {d}
              </button>
            ))}
          </div>
        </div>

        {!preserveMatcher ? (
          <div className="sm:col-span-7 space-y-1">
            <label className="block text-[0.6875rem] font-medium text-zinc-400">
              Tool Domain
            </label>
            <SegmentedControl
              size="sm"
              fullWidth
              value={domain}
              onChange={(v) => setDomain(v as RuleDomain)}
              options={[
                { value: "command", label: "Command" },
                { value: "file", label: "File" },
                { value: "web", label: "Web" },
                { value: "mcp", label: "MCP" },
                { value: "orchestration", label: "Orchestration" },
              ]}
            />
          </div>
        ) : (
          <div className="sm:col-span-7 space-y-1">
            <label className="block text-[0.6875rem] font-medium text-zinc-400">
              Matcher
            </label>
            <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 px-3 py-1.5 flex items-center justify-between gap-2">
              <span className="text-[0.6875rem] text-zinc-400 truncate">
                Preserving existing{" "}
                <code className="font-mono text-zinc-200">
                  {initialMatcher?.kind}
                </code>{" "}
                matcher
              </span>
              <button
                type="button"
                onClick={() => setPreserveMatcher(false)}
                className="text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 shrink-0"
              >
                Change matcher
              </button>
            </div>
          </div>
        )}
      </div>

      {/* Domain-Specific Fields */}
      {!preserveMatcher && domain === "command" && (
        <div className="space-y-2.5">
          <div className="grid grid-cols-1 sm:grid-cols-12 gap-2.5">
            <div className="sm:col-span-5 space-y-1">
              <label className="block text-[0.6875rem] font-medium text-zinc-400">
                Program (PATH binary or{" "}
                <code className="font-mono text-zinc-300">./</code> script)
              </label>
              <input
                type="text"
                value={cmdProgram}
                onChange={(e) => setCmdProgram(e.target.value)}
                placeholder="cargo or ./gradlew"
                className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
              />
            </div>
            <div className="sm:col-span-7 space-y-1">
              <label className="block text-[0.6875rem] font-medium text-zinc-400">
                Leading arg tokens (optional, space-separated)
              </label>
              <input
                type="text"
                value={cmdArgsPrefix}
                onChange={(e) => setCmdArgsPrefix(e.target.value)}
                placeholder="test  or  run build  (empty = any args)"
                className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
              />
            </div>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {COMMAND_PRESETS.map((preset) => (
              <button
                key={preset.label}
                type="button"
                onClick={() => {
                  setCmdProgram(preset.program);
                  setCmdArgsPrefix(preset.argsPrefix);
                }}
                className="rounded-full border border-zinc-800 bg-zinc-950 hover:border-zinc-700 px-2 py-0.5 font-mono text-[0.625rem] text-zinc-400 hover:text-zinc-200 transition"
              >
                {preset.label}
              </button>
            ))}
          </div>
        </div>
      )}

      {!preserveMatcher && domain === "file" && (
        <div className="space-y-2.5">
          <div className="space-y-1">
            <label className="block text-[0.6875rem] font-medium text-zinc-400">
              Actions (empty = all)
            </label>
            <div className="flex flex-wrap gap-1.5">
              {FILE_ACTIONS.map((act) => (
                <button
                  key={act}
                  type="button"
                  onClick={() => toggleChip(fileActions, act, setFileActions)}
                  className={`rounded-full border px-2 py-1 font-mono text-[0.6875rem] transition-colors ${
                    fileActions.includes(act)
                      ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
                      : "border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200"
                  }`}
                >
                  {act}
                </button>
              ))}
            </div>
          </div>
          <div className="space-y-1">
            <label className="block text-[0.6875rem] font-medium text-zinc-400">
              Workspace-relative glob
            </label>
            <input
              type="text"
              value={fileGlob}
              onChange={(e) => setFileGlob(e.target.value)}
              placeholder="src/** or **/.env*"
              className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
            />
          </div>
        </div>
      )}

      {!preserveMatcher && domain === "web" && (
        <div className="space-y-2.5">
          <div className="flex flex-wrap gap-1.5">
            {WEB_ACTIONS.map((act) => (
              <button
                key={act}
                type="button"
                onClick={() => toggleChip(webActions, act, setWebActions)}
                className={`rounded-full border px-2 py-1 font-mono text-[0.6875rem] transition-colors ${
                  webActions.includes(act)
                    ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
                    : "border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {act}
              </button>
            ))}
          </div>
          <input
            type="text"
            value={webDomain}
            onChange={(e) => setWebDomain(e.target.value)}
            placeholder="Optional domain glob (e.g. *.rust-lang.org)"
            className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
          />
        </div>
      )}

      {!preserveMatcher && domain === "mcp" && (
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
          <input
            type="text"
            value={mcpServer}
            onChange={(e) => setMcpServer(e.target.value)}
            placeholder="MCP server name or *"
            className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
          />
          <input
            type="text"
            value={mcpTool}
            onChange={(e) => setMcpTool(e.target.value)}
            placeholder="Tool name or *"
            className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
          />
        </div>
      )}

      {!preserveMatcher && domain === "orchestration" && (
        <div className="space-y-1">
          <label className="block text-[0.6875rem] font-medium text-zinc-400">
            Actions (empty = all)
          </label>
          <div className="flex flex-wrap gap-1.5">
            {ORCHESTRATION_ACTIONS.map((act) => (
              <button
                key={act}
                type="button"
                onClick={() => toggleChip(orchActions, act, setOrchActions)}
                className={`rounded-full border px-2 py-1 font-mono text-[0.6875rem] transition-colors ${
                  orchActions.includes(act)
                    ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
                    : "border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {act}
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Optional Note */}
      <div className="space-y-1">
        <label className="block text-[0.6875rem] font-medium text-zinc-400">
          Optional Note
        </label>
        <input
          type="text"
          value={description}
          onChange={(e) => setDescription(e.target.value)}
          placeholder="e.g. Allow local CI checks"
          className="w-full rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none focus:ring-1 focus:ring-violet-500/30"
        />
      </div>
    </form>
  );
}
