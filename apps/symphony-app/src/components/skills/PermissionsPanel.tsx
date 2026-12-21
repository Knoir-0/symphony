import { useCallback, useEffect, useMemo, useState } from "react";
import { Plus, Shield, ShieldCheck, Trash2, X } from "lucide-react";
import {
  deletePermissionRule,
  listPermissionRules,
  upsertPermissionRule,
} from "../../api";
import type {
  FileAction,
  GitAction,
  PermissionDecision,
  PermissionMatcher,
  PermissionRule,
  PermissionScopeLevel,
  WebAction,
} from "../../types";
import { formatPermissionMatcher } from "../orchestrate/ApprovalQueueCard";
import { InlineConfirm } from "../ui/InlineConfirm";
import { SegmentedControl } from "../ui/SegmentedControl";
import { useToast } from "../ui/Toast";

type RuleDomain = "shell" | "file" | "git" | "web" | "mcp";
type ScopeFilter = "all" | "workspace" | "global";

const FILE_ACTIONS: FileAction[] = [
  "read",
  "write",
  "edit",
  "delete",
  "move",
  "list",
  "search",
];

const GIT_ACTIONS: GitAction[] = [
  "status",
  "diff",
  "show",
  "log",
  "blame",
  "commit",
  "push",
  "create_pr",
];

const WEB_ACTIONS: WebAction[] = ["search", "fetch"];

const DECISION_BADGE_STYLES: Record<PermissionDecision, string> = {
  allow: "bg-emerald-500/15 border-emerald-400/35 text-emerald-300",
  ask: "bg-amber-500/15 border-amber-400/35 text-amber-300",
  deny: "bg-rose-500/15 border-rose-400/35 text-rose-300",
};

interface PermissionsPanelProps {
  activeWorkspaceId: string | null;
  onRuleCountChange?: (count: number) => void;
}

export function PermissionsPanel({
  activeWorkspaceId,
  onRuleCountChange,
}: PermissionsPanelProps) {
  const toast = useToast();
  const [rules, setRules] = useState<PermissionRule[]>([]);
  const [loading, setLoading] = useState(true);
  const [scopeFilter, setScopeFilter] = useState<ScopeFilter>("all");
  const [showAddForm, setShowAddForm] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  // Add-rule form state
  const [ruleScope, setRuleScope] = useState<PermissionScopeLevel>(
    activeWorkspaceId ? "workspace" : "global",
  );
  const [decision, setDecision] = useState<PermissionDecision>("allow");
  const [domain, setDomain] = useState<RuleDomain>("shell");
  const [shellPattern, setShellPattern] = useState("cargo test *");
  const [fileActions, setFileActions] = useState<FileAction[]>([
    "write",
    "edit",
  ]);
  const [fileGlob, setFileGlob] = useState("src/**");
  const [gitActions, setGitActions] = useState<GitAction[]>(["push"]);
  const [gitTarget, setGitTarget] = useState("");
  const [webActions, setWebActions] = useState<WebAction[]>(["fetch"]);
  const [webDomain, setWebDomain] = useState("docs.rs");
  const [mcpServer, setMcpServer] = useState("*");
  const [mcpTool, setMcpTool] = useState("*");
  const [description, setDescription] = useState("");

  useEffect(() => {
    if (!activeWorkspaceId && ruleScope === "workspace") {
      setRuleScope("global");
    }
  }, [activeWorkspaceId, ruleScope]);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const list = await listPermissionRules(activeWorkspaceId);
      setRules(list);
      onRuleCountChange?.(list.length);
    } catch (e) {
      toast.error(`Failed to load permission rules: ${String(e)}`);
    } finally {
      setLoading(false);
    }
  }, [activeWorkspaceId, onRuleCountChange, toast]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const filteredRules = useMemo(() => {
    if (scopeFilter === "all") return rules;
    return rules.filter((r) => r.scope === scopeFilter);
  }, [rules, scopeFilter]);

  const buildMatcher = (): PermissionMatcher | null => {
    switch (domain) {
      case "shell": {
        const pat = shellPattern.trim();
        if (!pat) return null;
        return { kind: "shell", pattern: pat };
      }
      case "file": {
        const glob = fileGlob.trim();
        if (!glob) return null;
        return { kind: "file", actions: fileActions, glob };
      }
      case "git":
        return {
          kind: "git",
          actions: gitActions,
          target_glob: gitTarget.trim() || null,
        };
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
    }
  };

  const handleSaveRule = async () => {
    const matcher = buildMatcher();
    if (!matcher) {
      toast.warning("Provide a valid pattern before saving.");
      return;
    }
    const effectiveScope: PermissionScopeLevel =
      ruleScope === "workspace" && activeWorkspaceId ? "workspace" : "global";

    setSaving(true);
    try {
      await upsertPermissionRule({
        scope: effectiveScope,
        workspace_id:
          effectiveScope === "workspace" ? activeWorkspaceId : null,
        matcher,
        decision,
        description: description.trim() || null,
      });
      setDescription("");
      setShowAddForm(false);
      await refresh();
      toast.success(`Saved rule: ${formatPermissionMatcher(matcher)}`);
    } catch (e) {
      toast.error(`Failed to save rule: ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteRule = async (ruleId: string) => {
    try {
      await deletePermissionRule(ruleId);
      setConfirmDeleteId(null);
      await refresh();
      toast.info("Permission rule removed");
    } catch (e) {
      toast.error(`Failed to delete rule: ${String(e)}`);
    }
  };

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

  return (
    <div className="max-w-4xl space-y-4">
      {/* Mode Defaults Overview Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden divide-y divide-zinc-800/80">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <ShieldCheck className="h-4 w-4 text-violet-300" />
            <h2 className="text-xs font-semibold text-zinc-100">
              Built-in Mode Defaults
            </h2>
          </div>
          <span className="text-[11px] text-zinc-500">
            Precedence: Hard Safety → Deny → Allow → Ask → Mode Default
          </span>
        </div>
        <div className="p-4 space-y-2 text-xs text-zinc-300">
          <div className="flex flex-col sm:flex-row sm:items-baseline gap-1 sm:gap-2">
            <span className="inline-flex items-center rounded-md bg-violet-500/15 border border-violet-400/30 px-1.5 py-0.5 text-[10px] font-semibold text-violet-300 w-fit shrink-0">
              Plan
            </span>
            <p className="text-zinc-400">
              Allows <code className="font-mono text-zinc-200">file(read)</code>
              , <code className="font-mono text-zinc-200">git(read)</code>, and
              read-only shell inspection; denies all file/git mutations and
              redirections.
            </p>
          </div>
          <div className="flex flex-col sm:flex-row sm:items-baseline gap-1 sm:gap-2">
            <span className="inline-flex items-center rounded-md bg-emerald-500/15 border border-emerald-400/30 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300 w-fit shrink-0">
              Agent &amp; Goals
            </span>
            <p className="text-zinc-400">
              Allows workspace reads/writes/edits, local{" "}
              <code className="font-mono text-zinc-200">git(commit)</code>, and
              standard build/test commands; pauses for approval on{" "}
              <code className="font-mono text-zinc-200">
                file(delete,move)
              </code>
              , <code className="font-mono text-zinc-200">git(push,pr)</code>,
              other shell commands, web, and MCP tools.
            </p>
          </div>
          <div className="flex flex-col sm:flex-row sm:items-baseline gap-1 sm:gap-2">
            <span className="inline-flex items-center rounded-md bg-rose-500/15 border border-rose-400/30 px-1.5 py-0.5 text-[10px] font-semibold text-rose-300 w-fit shrink-0">
              Hard Safety
            </span>
            <p className="text-zinc-500">
              Always denies privilege escalation (
              <code className="font-mono">sudo</code>,{" "}
              <code className="font-mono">mkfs</code>,{" "}
              <code className="font-mono">rm -rf /</code>), worktree escapes (
              <code className="font-mono">..</code>), and direct edits to{" "}
              <code className="font-mono">.git</code> /{" "}
              <code className="font-mono">.symphony</code>.
            </p>
          </div>
        </div>
      </div>

      {/* Add Rule Form */}
      {showAddForm && (
        <div className="rounded-2xl border border-violet-500/35 bg-zinc-900/90 overflow-hidden divide-y divide-zinc-800/80">
          <div className="px-4 py-3 flex items-center justify-between gap-2">
            <h3 className="text-xs font-semibold text-zinc-100">
              New Scoped Permission Rule
            </h3>
            <button
              type="button"
              onClick={() => setShowAddForm(false)}
              className="p-1 rounded-lg text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>

          <div className="p-4 space-y-3.5 text-xs">
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <div className="space-y-1.5">
                <label className="text-[11px] font-medium text-zinc-400">
                  Scope
                </label>
                <SegmentedControl
                  size="sm"
                  value={ruleScope}
                  onChange={(v) => setRuleScope(v as PermissionScopeLevel)}
                  options={[
                    ...(activeWorkspaceId
                      ? [{ value: "workspace", label: "Active Workspace" }]
                      : []),
                    { value: "global", label: "Global" },
                  ]}
                />
              </div>

              <div className="space-y-1.5">
                <label className="text-[11px] font-medium text-zinc-400">
                  Decision
                </label>
                <div className="grid grid-cols-3 gap-1.5">
                  {(["allow", "ask", "deny"] as PermissionDecision[]).map(
                    (d) => (
                      <button
                        key={d}
                        type="button"
                        onClick={() => setDecision(d)}
                        className={`rounded-lg border px-2.5 py-1.5 text-xs font-medium capitalize transition-colors ${
                          decision === d
                            ? DECISION_BADGE_STYLES[d]
                            : "border-zinc-800 bg-zinc-950 text-zinc-400 hover:text-zinc-200"
                        }`}
                      >
                        {d}
                      </button>
                    ),
                  )}
                </div>
              </div>
            </div>

            <div className="space-y-1.5">
              <label className="text-[11px] font-medium text-zinc-400">
                Tool Domain
              </label>
              <SegmentedControl
                size="sm"
                value={domain}
                onChange={(v) => setDomain(v as RuleDomain)}
                options={[
                  { value: "shell", label: "Shell" },
                  { value: "file", label: "File" },
                  { value: "git", label: "Git" },
                  { value: "web", label: "Web" },
                  { value: "mcp", label: "MCP" },
                ]}
              />
            </div>

            {domain === "shell" && (
              <div className="space-y-2">
                <label className="text-[11px] font-medium text-zinc-400">
                  Command pattern (trailing <code className="font-mono">*</code>{" "}
                  matches arguments)
                </label>
                <input
                  type="text"
                  value={shellPattern}
                  onChange={(e) => setShellPattern(e.target.value)}
                  placeholder="cargo test *"
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
                />
                <div className="flex flex-wrap gap-1.5">
                  {[
                    "cargo clippy *",
                    "npm run *",
                    "pytest *",
                    "docker compose *",
                    "curl https://docs.rs/*",
                  ].map((preset) => (
                    <button
                      key={preset}
                      type="button"
                      onClick={() => setShellPattern(preset)}
                      className="rounded-md border border-zinc-800 bg-zinc-950 hover:border-zinc-700 px-2 py-0.5 font-mono text-[10px] text-zinc-400 hover:text-zinc-200"
                    >
                      {preset}
                    </button>
                  ))}
                </div>
              </div>
            )}

            {domain === "file" && (
              <div className="space-y-2.5">
                <div className="space-y-1">
                  <label className="text-[11px] font-medium text-zinc-400">
                    Actions (empty = all)
                  </label>
                  <div className="flex flex-wrap gap-1.5">
                    {FILE_ACTIONS.map((act) => (
                      <button
                        key={act}
                        type="button"
                        onClick={() =>
                          toggleChip(fileActions, act, setFileActions)
                        }
                        className={`rounded-md border px-2 py-1 font-mono text-[11px] transition-colors ${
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
                  <label className="text-[11px] font-medium text-zinc-400">
                    Workspace-relative glob
                  </label>
                  <input
                    type="text"
                    value={fileGlob}
                    onChange={(e) => setFileGlob(e.target.value)}
                    placeholder="src/** or **/.env*"
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
                  />
                </div>
              </div>
            )}

            {domain === "git" && (
              <div className="space-y-2.5">
                <div className="space-y-1">
                  <label className="text-[11px] font-medium text-zinc-400">
                    Git actions (empty = all)
                  </label>
                  <div className="flex flex-wrap gap-1.5">
                    {GIT_ACTIONS.map((act) => (
                      <button
                        key={act}
                        type="button"
                        onClick={() =>
                          toggleChip(gitActions, act, setGitActions)
                        }
                        className={`rounded-md border px-2 py-1 font-mono text-[11px] transition-colors ${
                          gitActions.includes(act)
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
                  <label className="text-[11px] font-medium text-zinc-400">
                    Optional remote/branch glob
                  </label>
                  <input
                    type="text"
                    value={gitTarget}
                    onChange={(e) => setGitTarget(e.target.value)}
                    placeholder="origin or feat/*"
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
                  />
                </div>
              </div>
            )}

            {domain === "web" && (
              <div className="space-y-2.5">
                <div className="flex flex-wrap gap-1.5">
                  {WEB_ACTIONS.map((act) => (
                    <button
                      key={act}
                      type="button"
                      onClick={() => toggleChip(webActions, act, setWebActions)}
                      className={`rounded-md border px-2 py-1 font-mono text-[11px] transition-colors ${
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
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
                />
              </div>
            )}

            {domain === "mcp" && (
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                <input
                  type="text"
                  value={mcpServer}
                  onChange={(e) => setMcpServer(e.target.value)}
                  placeholder="MCP server name or *"
                  className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
                />
                <input
                  type="text"
                  value={mcpTool}
                  onChange={(e) => setMcpTool(e.target.value)}
                  placeholder="Tool name or *"
                  className="rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
                />
              </div>
            )}

            <input
              type="text"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="Optional note (e.g. Allow local CI checks)"
              className="w-full rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-500 focus:outline-none"
            />
          </div>

          <div className="px-4 py-2.5 bg-zinc-900/80 flex items-center justify-end gap-2">
            <button
              type="button"
              onClick={() => setShowAddForm(false)}
              className="rounded-lg border border-zinc-700 bg-zinc-800 hover:bg-zinc-700 px-3 py-1.5 text-xs text-zinc-200"
            >
              Cancel
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => void handleSaveRule()}
              className="rounded-lg bg-violet-600 hover:bg-violet-500 px-3.5 py-1.5 text-xs font-semibold text-white disabled:opacity-50"
            >
              {saving ? "Saving..." : "Save Rule"}
            </button>
          </div>
        </div>
      )}

      {/* Rules List Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden divide-y divide-zinc-800/80">
        <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2.5 flex-wrap">
            <div className="flex items-center gap-2">
              <Shield className="h-4 w-4 text-zinc-400" />
              <h2 className="text-xs font-semibold text-zinc-100">
                Scoped Rules ({filteredRules.length})
              </h2>
            </div>
            <SegmentedControl
              size="sm"
              value={scopeFilter}
              onChange={(v) => setScopeFilter(v as ScopeFilter)}
              options={[
                { value: "all", label: "All" },
                { value: "workspace", label: "Workspace" },
                { value: "global", label: "Global" },
              ]}
            />
          </div>

          <button
            type="button"
            onClick={() => setShowAddForm((prev) => !prev)}
            className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 px-3 py-1.5 text-xs font-semibold text-white transition-colors"
          >
            <Plus className="h-3.5 w-3.5" />
            Add Rule
          </button>
        </div>

        {loading ? (
          <div className="p-6 text-center text-xs text-zinc-500">
            Loading permission rules...
          </div>
        ) : filteredRules.length === 0 ? (
          <div className="p-6 text-center space-y-1">
            <p className="text-xs text-zinc-300">No custom scoped rules yet.</p>
            <p className="text-[11px] text-zinc-500">
              Built-in mode defaults apply automatically. Add a rule above or
              click &ldquo;Workspace&rdquo; on any approval prompt to save one.
            </p>
          </div>
        ) : (
          filteredRules.map((rule) => (
            <div
              key={rule.id}
              className="px-4 py-3 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2"
            >
              <div className="min-w-0 space-y-1">
                <div className="flex items-center gap-2 flex-wrap">
                  <span
                    className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wide ${DECISION_BADGE_STYLES[rule.decision]}`}
                  >
                    {rule.decision}
                  </span>
                  <code className="font-mono text-xs text-zinc-100 break-all">
                    {formatPermissionMatcher(rule.matcher)}
                  </code>
                  <span className="inline-flex items-center rounded-md bg-zinc-800 px-1.5 py-0.5 text-[10px] text-zinc-400 capitalize">
                    {rule.scope}
                  </span>
                </div>
                {rule.description && (
                  <p className="text-[11px] text-zinc-400">
                    {rule.description}
                  </p>
                )}
              </div>

              <div className="shrink-0 flex items-center justify-end">
                {confirmDeleteId === rule.id ? (
                  <InlineConfirm
                    variant="inline"
                    prompt="Remove rule?"
                    confirmLabel="Remove"
                    onConfirm={() => void handleDeleteRule(rule.id)}
                    onCancel={() => setConfirmDeleteId(null)}
                  />
                ) : (
                  <button
                    type="button"
                    onClick={() => setConfirmDeleteId(rule.id)}
                    title="Delete rule"
                    className="p-1.5 rounded-lg text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition-colors"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
