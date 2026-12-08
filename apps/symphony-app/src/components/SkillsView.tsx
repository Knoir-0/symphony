import { useCallback, useEffect, useMemo, useState } from "react";
import {
  BookOpen,
  CheckCircle2,
  Loader2,
  Plug,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Trash2,
  Wrench,
  XCircle,
} from "lucide-react";
import {
  deleteCustomSkill,
  deleteMcpServer,
  getSkill,
  listAgentTools,
  listMcpServers,
  listSkills,
  refreshMcpServer,
  saveCustomSkill,
  upsertMcpServer,
} from "../api";
import type {
  AgentToolDefinition,
  McpServerView,
  McpTransport,
  SkillDocument,
  SkillSummary,
} from "../types";
import { MarkdownContent } from "./MarkdownContent";

type SkillsTab = "playbooks" | "tools" | "mcp";

interface SkillsViewProps {
  daemonPort: number;
  activeWorkspaceId: string | null;
}

const DEFAULT_NEW_SKILL_TEMPLATE = `---
name: my-custom-skill
description: Describe when agents should load and follow this playbook.
domain: custom
roles: [conductor, researcher, coder, verifier]
tools: [grep_search, read_file, edit_file, run_tests]
auto_match: [custom]
---
# Workflow

1. Inspect the relevant files using \`grep_search\` and \`read_file\`.
2. Apply minimal, surgical edits using \`edit_file\`.
3. Verify with \`run_tests\` and \`run_linter\`.
`;

export function SkillsView({ daemonPort, activeWorkspaceId }: SkillsViewProps) {
  const [tab, setTab] = useState<SkillsTab>("playbooks");
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [selectedSkill, setSelectedSkill] = useState<SkillDocument | null>(null);
  const [showRawSkill, setShowRawSkill] = useState(false);
  const [tools, setTools] = useState<AgentToolDefinition[]>([]);
  const [mcpServers, setMcpServers] = useState<McpServerView[]>([]);
  const [searchQuery, setSearchQuery] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  // Create custom skill modal/drawer state
  const [showNewSkill, setShowNewSkill] = useState(false);
  const [newSkillName, setNewSkillName] = useState("my-custom-skill");
  const [newSkillBody, setNewSkillBody] = useState(DEFAULT_NEW_SKILL_TEMPLATE);

  // Add MCP server form state
  const [mcpName, setMcpName] = useState("");
  const [mcpType, setMcpType] = useState<"stdio" | "http">("stdio");
  const [mcpCommand, setMcpCommand] = useState("npx");
  const [mcpArgs, setMcpArgs] = useState("-y @modelcontextprotocol/server-filesystem .");
  const [mcpUrl, setMcpUrl] = useState("http://127.0.0.1:8000/mcp");
  const [busyKey, setBusyKey] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [sk, tl, mc] = await Promise.all([
        listSkills(daemonPort, activeWorkspaceId),
        listAgentTools(daemonPort),
        listMcpServers(daemonPort),
      ]);
      setSkills(sk);
      setTools(tl);
      setMcpServers(mc);
    } catch (e) {
      setError(
        e instanceof Error
          ? e.message
          : typeof e === "string"
            ? e
            : "Failed to load skills & tools from symphony-daemon",
      );
    } finally {
      setLoading(false);
    }
  }, [daemonPort, activeWorkspaceId]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const filteredSkills = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return skills;
    return skills.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.domain.toLowerCase().includes(q),
    );
  }, [skills, searchQuery]);

  const filteredTools = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return tools;
    return tools.filter(
      (t) =>
        t.name.toLowerCase().includes(q) ||
        t.description.toLowerCase().includes(q) ||
        t.category.toLowerCase().includes(q),
    );
  }, [tools, searchQuery]);

  async function handleSelectSkill(name: string) {
    setError(null);
    try {
      const doc = await getSkill(daemonPort, name, activeWorkspaceId);
      setSelectedSkill(doc);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to read skill");
    }
  }

  async function handleSaveCustomSkill() {
    setBusyKey("save-skill");
    setError(null);
    setNotice(null);
    try {
      const saved = await saveCustomSkill(daemonPort, newSkillName, newSkillBody);
      setNotice(`Saved custom skill "${saved.name}".`);
      setShowNewSkill(false);
      setSelectedSkill(saved);
      await loadAll();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to save skill");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleDeleteSkill(name: string) {
    setBusyKey(`del-skill-${name}`);
    setError(null);
    try {
      await deleteCustomSkill(daemonPort, name);
      if (selectedSkill?.name === name) setSelectedSkill(null);
      setNotice(`Deleted custom skill "${name}".`);
      await loadAll();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to delete skill");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleAddMcpServer() {
    if (!mcpName.trim()) {
      setError("Enter a unique name for the MCP server.");
      return;
    }
    setBusyKey("add-mcp");
    setError(null);
    setNotice(null);
    try {
      const transport: McpTransport =
        mcpType === "stdio"
          ? {
              type: "stdio",
              command: mcpCommand.trim(),
              args: mcpArgs
                .trim()
                .split(/\s+/)
                .filter(Boolean),
            }
          : {
              type: "http",
              url: mcpUrl.trim(),
            };
      const view = await upsertMcpServer(daemonPort, mcpName.trim(), transport, true);
      setMcpName("");
      setNotice(
        view.status.connected
          ? `Connected MCP server "${view.config.name}" (${view.status.tools_count} tools).`
          : `Saved MCP server "${view.config.name}" (status: ${view.status.last_error ?? "disconnected"}).`,
      );
      await loadAll();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to add MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleRefreshMcp(name: string) {
    setBusyKey(`refresh-mcp-${name}`);
    setError(null);
    try {
      const status = await refreshMcpServer(daemonPort, name);
      setNotice(
        status.connected
          ? `Refreshed "${name}": ${status.tools_count} tool(s) available.`
          : `"${name}" failed to connect: ${status.last_error ?? "unknown error"}`,
      );
      await loadAll();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to refresh MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleDeleteMcp(name: string) {
    setBusyKey(`del-mcp-${name}`);
    setError(null);
    try {
      await deleteMcpServer(daemonPort, name);
      setNotice(`Removed MCP server "${name}".`);
      await loadAll();
    } catch (e) {
      setError(e instanceof Error ? e.message : "Failed to delete MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  return (
    <div className="space-y-5">
      {/* Header Controls */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="inline-flex rounded-xl border border-zinc-800 bg-zinc-900/80 p-1">
          <button
            type="button"
            onClick={() => setTab("playbooks")}
            className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium transition ${
              tab === "playbooks"
                ? "bg-violet-600 text-white"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <BookOpen className="h-3.5 w-3.5" />
            Playbooks ({skills.length})
          </button>
          <button
            type="button"
            onClick={() => setTab("tools")}
            className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium transition ${
              tab === "tools"
                ? "bg-violet-600 text-white"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <Wrench className="h-3.5 w-3.5" />
            Tools ({tools.length})
          </button>
          <button
            type="button"
            onClick={() => setTab("mcp")}
            className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium transition ${
              tab === "mcp"
                ? "bg-violet-600 text-white"
                : "text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <Plug className="h-3.5 w-3.5" />
            MCP Servers ({mcpServers.length})
          </button>
        </div>

        <div className="flex items-center gap-2">
          {tab !== "mcp" && (
            <div className="relative">
              <Search className="h-3.5 w-3.5 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={`Filter ${tab}...`}
                className="pl-8 pr-3 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900 text-xs text-zinc-200 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500"
              />
            </div>
          )}
          {tab === "playbooks" && (
            <button
              type="button"
              onClick={() => setShowNewSkill((v) => !v)}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
            >
              <Plus className="h-3.5 w-3.5" />
              New Skill
            </button>
          )}
          <button
            type="button"
            onClick={() => void loadAll()}
            disabled={loading}
            className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`} />
            Refresh
          </button>
        </div>
      </div>

      {error && (
        <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-200">
          {error}
        </div>
      )}
      {notice && (
        <div className="rounded-xl border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-200">
          {notice}
        </div>
      )}

      {/* Playbooks Tab */}
      {tab === "playbooks" && (
        <div className="space-y-4">
          {showNewSkill && (
            <div className="rounded-2xl border border-violet-500/30 bg-zinc-900/90 p-4 space-y-3">
              <div className="flex items-center justify-between">
                <h3 className="text-sm font-semibold text-zinc-100 flex items-center gap-1.5">
                  <Sparkles className="h-4 w-4 text-violet-400" />
                  Create Custom SKILL.md Playbook
                </h3>
                <button
                  type="button"
                  onClick={() => setShowNewSkill(false)}
                  className="text-xs text-zinc-400 hover:text-zinc-200"
                >
                  Cancel
                </button>
              </div>
              <input
                type="text"
                value={newSkillName}
                onChange={(e) => {
                  const val = e.target.value;
                  setNewSkillName(val);
                  setNewSkillBody((prev) =>
                    prev.replace(/^name:\s*.*$/m, `name: ${val.trim() || "my-custom-skill"}`),
                  );
                }}
                placeholder="skill-slug-name"
                className="w-full rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-200 font-mono"
              />
              <textarea
                rows={10}
                value={newSkillBody}
                onChange={(e) => setNewSkillBody(e.target.value)}
                className="w-full rounded-lg border border-zinc-800 bg-zinc-950 p-3 text-xs text-zinc-200 font-mono"
              />
              <div className="flex justify-end">
                <button
                  type="button"
                  onClick={() => void handleSaveCustomSkill()}
                  disabled={busyKey === "save-skill"}
                  className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white"
                >
                  {busyKey === "save-skill" && (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  )}
                  Save Playbook
                </button>
              </div>
            </div>
          )}

          <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
            <div className="lg:col-span-5 space-y-2 max-h-[65vh] overflow-y-auto pr-1">
              {filteredSkills.map((sk) => (
                <button
                  key={sk.name}
                  type="button"
                  onClick={() => void handleSelectSkill(sk.name)}
                  className={`w-full text-left rounded-xl border p-3 transition ${
                    selectedSkill?.name === sk.name
                      ? "border-violet-500/60 bg-violet-500/10"
                      : "border-zinc-800 bg-zinc-900/70 hover:border-zinc-700"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-mono text-xs font-semibold text-zinc-100">
                      {sk.name}
                    </span>
                    <span className="px-2 py-0.5 rounded-full text-[10px] uppercase tracking-wider bg-zinc-800 text-zinc-300">
                      {sk.scope}
                    </span>
                  </div>
                  <p className="mt-1 text-xs text-zinc-400 line-clamp-2">
                    {sk.description}
                  </p>
                </button>
              ))}
            </div>

            <div className="lg:col-span-7 rounded-2xl border border-zinc-800 bg-zinc-900/70 p-4 min-h-[300px]">
              {selectedSkill ? (
                <div className="space-y-3">
                  <div className="flex items-start justify-between gap-3">
                    <div>
                      <h3 className="font-mono text-sm font-semibold text-zinc-100">
                        {selectedSkill.name}
                      </h3>
                      <p className="text-xs text-zinc-400 mt-0.5">
                        {selectedSkill.description}
                      </p>
                    </div>
                    <div className="flex items-center gap-2 shrink-0">
                      <div className="inline-flex rounded-lg border border-zinc-800 bg-zinc-950 p-0.5 text-[11px]">
                        <button
                          type="button"
                          onClick={() => setShowRawSkill(false)}
                          className={`px-2 py-0.5 rounded-md font-medium transition ${
                            !showRawSkill
                              ? "bg-zinc-800 text-zinc-100"
                              : "text-zinc-400 hover:text-zinc-200"
                          }`}
                        >
                          Formatted
                        </button>
                        <button
                          type="button"
                          onClick={() => setShowRawSkill(true)}
                          className={`px-2 py-0.5 rounded-md font-medium transition ${
                            showRawSkill
                              ? "bg-zinc-800 text-zinc-100"
                              : "text-zinc-400 hover:text-zinc-200"
                          }`}
                        >
                          Raw
                        </button>
                      </div>
                      {selectedSkill.scope === "global" && (
                        <button
                          type="button"
                          onClick={() => void handleDeleteSkill(selectedSkill.name)}
                          disabled={busyKey === `del-skill-${selectedSkill.name}`}
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-rose-300 border border-rose-500/30 hover:bg-rose-500/10"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                          Delete
                        </button>
                      )}
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {selectedSkill.roles.map((r) => (
                      <span
                        key={r}
                        className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[11px]"
                      >
                        role:{r}
                      </span>
                    ))}
                    {selectedSkill.recommended_tools.map((t) => (
                      <span
                        key={t}
                        className="px-2 py-0.5 rounded-md bg-zinc-800 text-zinc-300 font-mono text-[11px]"
                      >
                        {t}
                      </span>
                    ))}
                  </div>
                  {showRawSkill ? (
                    <pre className="rounded-xl border border-zinc-800 bg-zinc-950 p-3.5 text-xs text-zinc-200 whitespace-pre-wrap font-mono overflow-x-auto max-h-[45vh]">
                      {selectedSkill.instructions}
                    </pre>
                  ) : (
                    <div className="rounded-xl border border-zinc-800 bg-zinc-950 p-4 overflow-y-auto max-h-[45vh]">
                      <MarkdownContent
                        content={selectedSkill.instructions}
                        compact
                      />
                    </div>
                  )}
                </div>
              ) : (
                <div className="h-full flex flex-col items-center justify-center text-center text-zinc-500 py-12">
                  <BookOpen className="h-8 w-8 mb-2 opacity-50" />
                  <p className="text-xs">
                    Select any playbook to inspect its SKILL.md workflow, roles, and tools.
                  </p>
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Tools Tab */}
      {tab === "tools" && (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          {filteredTools.map((tool) => (
            <div
              key={tool.name}
              className="rounded-xl border border-zinc-800 bg-zinc-900/70 p-3.5 space-y-2"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-xs font-semibold text-zinc-100">
                  {tool.name}
                </span>
                <div className="flex items-center gap-1.5">
                  <span className="px-2 py-0.5 rounded-full text-[10px] uppercase bg-zinc-800 text-zinc-300">
                    {tool.category}
                  </span>
                  <span
                    className={`px-2 py-0.5 rounded-full text-[10px] ${
                      tool.read_only
                        ? "bg-emerald-500/15 text-emerald-300"
                        : "bg-amber-500/15 text-amber-300"
                    }`}
                  >
                    {tool.read_only ? "read-only" : "read/write"}
                  </span>
                </div>
              </div>
              <p className="text-xs text-zinc-400">{tool.description}</p>
            </div>
          ))}
        </div>
      )}

      {/* MCP Servers Tab */}
      {tab === "mcp" && (
        <div className="space-y-4">
          <div className="rounded-2xl border border-zinc-800 bg-zinc-900/70 p-4 space-y-3">
            <h3 className="text-sm font-semibold text-zinc-100">
              Add External MCP Server
            </h3>
            <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
              <input
                type="text"
                value={mcpName}
                onChange={(e) => setMcpName(e.target.value)}
                placeholder="Server name (e.g. github, postgres)"
                className="rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-200"
              />
              <select
                value={mcpType}
                onChange={(e) => setMcpType(e.target.value as "stdio" | "http")}
                className="rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-200"
              >
                <option value="stdio">Stdio Subprocess</option>
                <option value="http">Streamable HTTP</option>
              </select>
              <button
                type="button"
                onClick={() => void handleAddMcpServer()}
                disabled={busyKey === "add-mcp"}
                className="inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white"
              >
                {busyKey === "add-mcp" ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Plus className="h-3.5 w-3.5" />
                )}
                Connect Server
              </button>
            </div>
            {mcpType === "stdio" ? (
              <div className="grid grid-cols-1 md:grid-cols-3 gap-3">
                <input
                  type="text"
                  value={mcpCommand}
                  onChange={(e) => setMcpCommand(e.target.value)}
                  placeholder="Command (e.g. npx, uvx, python3)"
                  className="rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-200 font-mono"
                />
                <input
                  type="text"
                  value={mcpArgs}
                  onChange={(e) => setMcpArgs(e.target.value)}
                  placeholder="Arguments (space separated)"
                  className="md:col-span-2 rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-200 font-mono"
                />
              </div>
            ) : (
              <input
                type="text"
                value={mcpUrl}
                onChange={(e) => setMcpUrl(e.target.value)}
                placeholder="https://example.com/mcp"
                className="w-full rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-1.5 text-xs text-zinc-200 font-mono"
              />
            )}
          </div>

          <div className="space-y-2.5">
            {mcpServers.length === 0 ? (
              <div className="rounded-xl border border-dashed border-zinc-800 p-8 text-center text-xs text-zinc-500">
                No MCP servers configured yet. Add any Stdio or Streamable HTTP MCP server above to expose its tools to Symphony agents.
              </div>
            ) : (
              mcpServers.map(({ config, status }) => (
                <div
                  key={config.name}
                  className="rounded-xl border border-zinc-800 bg-zinc-900/70 p-3.5 flex flex-wrap items-center justify-between gap-3"
                >
                  <div className="space-y-1">
                    <div className="flex items-center gap-2">
                      {status.connected ? (
                        <CheckCircle2 className="h-4 w-4 text-emerald-400" />
                      ) : (
                        <XCircle className="h-4 w-4 text-rose-400" />
                      )}
                      <span className="font-mono text-xs font-semibold text-zinc-100">
                        {config.name}
                      </span>
                      <span className="px-2 py-0.5 rounded-full text-[10px] bg-zinc-800 text-zinc-300">
                        {config.transport.type} · {status.tools_count} tools
                      </span>
                    </div>
                    {status.last_error && (
                      <p className="text-[11px] text-rose-300">{status.last_error}</p>
                    )}
                  </div>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => void handleRefreshMcp(config.name)}
                      disabled={busyKey === `refresh-mcp-${config.name}`}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs border border-zinc-700 text-zinc-300 hover:bg-zinc-800"
                    >
                      <RefreshCw className="h-3.5 w-3.5" />
                      Reconnect
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleDeleteMcp(config.name)}
                      disabled={busyKey === `del-mcp-${config.name}`}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs border border-rose-500/30 text-rose-300 hover:bg-rose-500/10"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                      Remove
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>
        </div>
      )}
    </div>
  );
}
