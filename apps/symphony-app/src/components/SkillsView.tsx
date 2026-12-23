import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  BookOpen,
  Brain,
  CheckCircle2,
  ChevronLeft,
  ChevronRight,
  Info,
  Loader2,
  Plug,
  Plus,
  RefreshCw,
  Search,
  Shield,
  Sparkles,
  Terminal,
  Trash2,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import {
  deleteCustomSkill,
  deleteMcpServer,
  getSkill,
  listAgentTools,
  listMcpServers,
  listSkills,
  listWorkspaceMemories,
  recordErrorLog,
  refreshMcpServer,
  saveCustomSkill,
  setSkillEnabled,
  upsertMcpServer,
} from "../api";
import type {
  AgentToolDefinition,
  McpServerView,
  McpTransport,
  SkillDocument,
  SkillSummary,
  ToolPermission,
} from "../types";
import { MarkdownContent } from "./MarkdownContent";
import { useToast } from "./ui/Toast";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { PermissionsPanel } from "./skills/PermissionsPanel";
import {
  MemoryWorkspace,
  type MemoryWorkspaceHandle,
} from "./memory/MemoryWorkspace";

type SkillsTab = "playbooks" | "tools" | "permissions" | "mcp" | "memory";

const TOOL_PERMISSION_BADGE_STYLES: Record<ToolPermission, string> = {
  read: "bg-emerald-500/15 text-emerald-300",
  write: "bg-amber-500/15 text-amber-300",
  execute: "bg-orange-500/15 text-orange-300",
  delete: "bg-rose-500/15 text-rose-300",
  network: "bg-sky-500/15 text-sky-300",
  external: "bg-violet-500/15 text-violet-300",
};

interface SkillsViewProps {
  daemonPort: number;
  activeWorkspaceId: string | null;
  activeWorkspaceName?: string | null;
  onSkillsCountChange?: (count: number) => void;
}

const DEFAULT_NEW_SKILL_TEMPLATE = `---
name: my-custom-skill
description: Describe when agents should load and follow this playbook.
domain: custom
roles: [conductor, researcher, coder, verifier]
tools: [grep_search, file, run_shell]
auto_match: [custom]
---
# Workflow

1. Inspect the relevant files using \`grep_search\` and \`file\` (\`action: "read"\`).
2. Apply minimal, surgical edits using \`file\` (\`action: "edit"\`).
3. Verify tests and linters with \`run_shell\`.
`;

const DOMAIN_LABELS: Record<string, string> = {
  core_engineering: "Core",
  language_stack: "Languages",
  quality_security: "Security & Quality",
  git_docs_ops: "Git & Ops",
  custom: "Custom",
};

function formatDomainLabel(domain: string): string {
  if (DOMAIN_LABELS[domain]) return DOMAIN_LABELS[domain];
  return domain
    .split(/[_-]+/)
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(" ");
}

function formatTransportSummary(transport: McpTransport): string {
  if (transport.type === "stdio") {
    const args = transport.args?.length ? ` ${transport.args.join(" ")}` : "";
    return `${transport.command}${args}`;
  }
  return transport.url;
}

function PlaybookSwitch({
  checked,
  disabled,
  label,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  onChange: () => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={onChange}
      className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition disabled:opacity-50 ${
        checked
          ? "bg-violet-500 border-violet-400"
          : "bg-zinc-800 border-zinc-700"
      }`}
    >
      <span
        className={`inline-block h-3.5 w-3.5 rounded-full bg-white transition-transform ${
          checked ? "translate-x-4" : "translate-x-0.5"
        }`}
      />
    </button>
  );
}

export function SkillsView({
  daemonPort,
  activeWorkspaceId,
  activeWorkspaceName = null,
  onSkillsCountChange,
}: SkillsViewProps) {
  const [tab, setTab] = useState<SkillsTab>("playbooks");
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [selectedSkill, setSelectedSkill] = useState<SkillDocument | null>(
    null,
  );
  const [loadingSkillName, setLoadingSkillName] = useState<string | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const [showRawSkill, setShowRawSkill] = useState(false);
  const [tools, setTools] = useState<AgentToolDefinition[]>([]);
  const [mcpServers, setMcpServers] = useState<McpServerView[]>([]);
  const [memoryCount, setMemoryCount] = useState<number>(0);
  const memoryWorkspaceRef = useRef<MemoryWorkspaceHandle | null>(null);

  // Filters
  const [searchQuery, setSearchQuery] = useState("");
  const [domainFilter, setDomainFilter] = useState<string>("all");
  const [toolCategoryFilter, setToolCategoryFilter] = useState<string>("all");

  // Status / feedback
  const [loading, setLoading] = useState(false);
  const toast = useToast();
  const lastErrorToastIdRef = useRef<string | null>(null);
  const lastNoticeToastIdRef = useRef<string | null>(null);

  const setError = useCallback(
    (next: string | null) => {
      if (next && next.trim()) {
        lastErrorToastIdRef.current = toast.error(next);
      } else if (lastErrorToastIdRef.current) {
        toast.dismiss(lastErrorToastIdRef.current);
        lastErrorToastIdRef.current = null;
      }
    },
    [toast],
  );

  const reportError = useCallback(
    (err: unknown, fallback: string) => {
      const message =
        err instanceof Error
          ? err.message
          : typeof err === "string" && err.trim()
            ? err
            : fallback;
      setError(message);
      if (message.trim()) {
        void recordErrorLog({
          level: "error",
          source: "ui::skills",
          message,
        });
      }
    },
    [setError],
  );

  const setNotice = useCallback(
    (next: string | null) => {
      if (next && next.trim()) {
        lastNoticeToastIdRef.current = toast.success(next);
      } else if (lastNoticeToastIdRef.current) {
        toast.dismiss(lastNoticeToastIdRef.current);
        lastNoticeToastIdRef.current = null;
      }
    },
    [toast],
  );
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [confirmDeleteSkill, setConfirmDeleteSkill] = useState<string | null>(
    null,
  );
  const [confirmDeleteMcp, setConfirmDeleteMcp] = useState<string | null>(null);

  // Create custom skill sheet state
  const [showNewSkill, setShowNewSkill] = useState(false);
  const [newSkillName, setNewSkillName] = useState("my-custom-skill");
  const [newSkillBody, setNewSkillBody] = useState(DEFAULT_NEW_SKILL_TEMPLATE);

  // Add MCP server sheet state
  const [showAddMcp, setShowAddMcp] = useState(false);
  const [mcpName, setMcpName] = useState("");
  const [mcpType, setMcpType] = useState<"stdio" | "http">("stdio");
  const [mcpCommand, setMcpCommand] = useState("npx");
  const [mcpArgs, setMcpArgs] = useState(
    "-y @modelcontextprotocol/server-filesystem .",
  );
  const [mcpUrl, setMcpUrl] = useState("http://127.0.0.1:8000/mcp");

  const loadAll = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [sk, tl, mc, mems] = await Promise.all([
        listSkills(daemonPort, activeWorkspaceId),
        listAgentTools(daemonPort),
        listMcpServers(daemonPort),
        activeWorkspaceId
          ? listWorkspaceMemories(daemonPort, activeWorkspaceId).catch(() => [])
          : Promise.resolve([]),
      ]);
      setSkills(sk);
      onSkillsCountChange?.(sk.length);
      setTools(tl);
      setMcpServers(mc);
      setMemoryCount(mems.length);
    } catch (e) {
      reportError(e, "Failed to load skills & tools from symphony-daemon");
    } finally {
      setLoading(false);
    }
  }, [daemonPort, activeWorkspaceId, onSkillsCountChange, reportError]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  // Close open sheets on Escape
  useEffect(() => {
    if (!showNewSkill && !showAddMcp) return;
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setShowNewSkill(false);
        setShowAddMcp(false);
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [showNewSkill, showAddMcp]);

  const availableDomains = useMemo(() => {
    const seen = new Set<string>();
    const ordered: string[] = [];
    for (const sk of skills) {
      if (sk.domain && !seen.has(sk.domain)) {
        seen.add(sk.domain);
        ordered.push(sk.domain);
      }
    }
    return ordered;
  }, [skills]);

  const availableToolCategories = useMemo(() => {
    const seen = new Set<string>();
    const ordered: string[] = [];
    for (const tool of tools) {
      if (tool.category && !seen.has(tool.category)) {
        seen.add(tool.category);
        ordered.push(tool.category);
      }
    }
    return ordered;
  }, [tools]);

  const filteredSkills = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return skills.filter((s) => {
      if (domainFilter !== "all" && s.domain !== domainFilter) return false;
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.domain.toLowerCase().includes(q)
      );
    });
  }, [skills, searchQuery, domainFilter]);

  const filteredTools = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return tools.filter((t) => {
      if (toolCategoryFilter !== "all" && t.category !== toolCategoryFilter) {
        return false;
      }
      if (!q) return true;
      return (
        t.name.toLowerCase().includes(q) ||
        t.description.toLowerCase().includes(q) ||
        t.category.toLowerCase().includes(q) ||
        (t.mcp_server?.toLowerCase().includes(q) ?? false)
      );
    });
  }, [tools, searchQuery, toolCategoryFilter]);

  const handleSelectSkill = useCallback(
    async (name: string, openMobileSheet = true) => {
      setError(null);
      setConfirmDeleteSkill(null);
      setLoadingSkillName(name);
      if (openMobileSheet) {
        setMobileDetailOpen(true);
      }
      try {
        const doc = await getSkill(daemonPort, name, activeWorkspaceId);
        setSelectedSkill(doc);
      } catch (e) {
        reportError(e, "Failed to read skill");
        if (openMobileSheet) {
          setMobileDetailOpen(false);
        }
      } finally {
        setLoadingSkillName(null);
      }
    },
    [daemonPort, activeWorkspaceId, reportError],
  );

  // Pre-populate the first playbook for desktop split view without hijacking mobile list view
  useEffect(() => {
    if (!selectedSkill && skills.length > 0 && !loadingSkillName) {
      void handleSelectSkill(skills[0].name, false);
    }
  }, [skills, selectedSkill, loadingSkillName, handleSelectSkill]);

  async function handleSaveCustomSkill() {
    setBusyKey("save-skill");
    setError(null);
    setNotice(null);
    try {
      const saved = await saveCustomSkill(
        daemonPort,
        newSkillName,
        newSkillBody,
      );
      setNotice(`Saved custom skill "${saved.name}".`);
      setShowNewSkill(false);
      setSelectedSkill(saved);
      setMobileDetailOpen(true);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to save skill");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleDeleteSkill(name: string) {
    setBusyKey(`del-skill-${name}`);
    setError(null);
    try {
      await deleteCustomSkill(daemonPort, name);
      if (selectedSkill?.name === name) {
        setSelectedSkill(null);
        setMobileDetailOpen(false);
      }
      setConfirmDeleteSkill(null);
      setNotice(`Deleted custom skill "${name}".`);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to delete skill");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleToggleSkillEnabled(name: string, nextEnabled: boolean) {
    setBusyKey(`toggle-skill-${name}`);
    setError(null);
    setNotice(null);
    try {
      const res = await setSkillEnabled(daemonPort, name, nextEnabled);
      setSkills((prev) =>
        prev.map((sk) =>
          sk.name === name ? { ...sk, enabled: res.enabled } : sk,
        ),
      );
      setSelectedSkill((prev) =>
        prev && prev.name === name ? { ...prev, enabled: res.enabled } : prev,
      );
    } catch (e) {
      reportError(
        e,
        `Failed to ${nextEnabled ? "enable" : "disable"} playbook "${name}"`,
      );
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
              args: mcpArgs.trim().split(/\s+/).filter(Boolean),
            }
          : {
              type: "http",
              url: mcpUrl.trim(),
            };
      const view = await upsertMcpServer(
        daemonPort,
        mcpName.trim(),
        transport,
        true,
      );
      setMcpName("");
      setShowAddMcp(false);
      setNotice(
        view.status.connected
          ? `Connected MCP server "${view.config.name}" (${view.status.tools_count} tools).`
          : `Saved MCP server "${view.config.name}" (status: ${view.status.last_error ?? "disconnected"}).`,
      );
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to add MCP server");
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
      reportError(e, "Failed to refresh MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleDeleteMcp(name: string) {
    setBusyKey(`del-mcp-${name}`);
    setError(null);
    try {
      await deleteMcpServer(daemonPort, name);
      setConfirmDeleteMcp(null);
      setNotice(`Removed MCP server "${name}".`);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to delete MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  function handleTabChange(next: SkillsTab) {
    setTab(next);
    setMobileDetailOpen(false);
    setConfirmDeleteSkill(null);
    setConfirmDeleteMcp(null);
  }

  const isMobilePlaybookDetail =
    tab === "playbooks" && mobileDetailOpen && Boolean(selectedSkill);

  return (
    <div className="flex flex-col gap-4">
      {/* Top Controls (hidden on mobile when drilled into a playbook detail) */}
      <div
        className={`space-y-3 ${isMobilePlaybookDetail ? "hidden lg:block" : ""}`}
      >
        <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-2.5">
          {/* Segmented Tabs: horizontally scrollable on narrow screens, inline on desktop */}
          <div className="overflow-x-auto no-scrollbar max-w-full">
            <SegmentedControl
              ariaLabel="Intelligence sections"
              value={tab}
              onChange={handleTabChange}
              options={[
                {
                  value: "playbooks",
                  label: "Playbooks",
                  icon: <BookOpen className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                  badge: skills.length,
                },
                {
                  value: "tools",
                  label: "Tools",
                  icon: <Wrench className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                  badge: tools.length,
                },
                {
                  value: "permissions",
                  label: "Permissions",
                  icon: <Shield className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                },
                {
                  value: "mcp",
                  label: "MCP",
                  icon: <Plug className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                  badge: mcpServers.length,
                },
                {
                  value: "memory",
                  label: "Memory",
                  icon: <Brain className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />,
                  badge: activeWorkspaceId ? memoryCount : undefined,
                },
              ]}
            />
          </div>

          {/* Search & Actions Row */}
          <div className="flex items-center gap-2">
            {tab !== "mcp" && tab !== "permissions" && tab !== "memory" && (
              <div className="relative flex-1 lg:w-64 lg:flex-none">
                <label htmlFor="skills-filter-input" className="sr-only">
                  Filter {tab}
                </label>
                <Search className="h-3.5 w-3.5 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" aria-hidden="true" />
                <input
                  id="skills-filter-input"
                  type="text"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder={`Filter ${tab}...`}
                  className="w-full pl-8 pr-7 py-1.5 rounded-lg border border-zinc-700 bg-zinc-950 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
                {searchQuery && (
                  <button
                    type="button"
                    onClick={() => setSearchQuery("")}
                    aria-label="Clear filter"
                    className="absolute right-2 top-1/2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                  >
                    <X className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}
              </div>
            )}

            {tab === "playbooks" && (
              <button
                type="button"
                onClick={() => setShowNewSkill(true)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition shrink-0"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                <span className="hidden sm:inline">New Playbook</span>
                <span className="sm:hidden">New</span>
              </button>
            )}

            {tab === "mcp" && (
              <button
                type="button"
                onClick={() => setShowAddMcp(true)}
                className="flex-1 lg:flex-none inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition shrink-0"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                Connect MCP Server
              </button>
            )}

            <button
              type="button"
              onClick={() => {
                void loadAll();
                if (tab === "memory") {
                  void memoryWorkspaceRef.current?.reload();
                }
              }}
              disabled={loading}
              aria-label="Refresh intelligence data"
              title="Refresh"
              className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-xs font-medium border border-zinc-800 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition shrink-0"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
              />
              <span className="hidden sm:inline">Refresh</span>
            </button>
          </div>
        </div>

        {/* Horizontal Domain Filter Chips (Playbooks) */}
        {tab === "playbooks" && availableDomains.length > 1 && (
          <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar pb-0.5">
            <button
              type="button"
              onClick={() => setDomainFilter("all")}
              className={`px-2.5 py-1 rounded-full text-xs font-medium whitespace-nowrap transition border ${
                domainFilter === "all"
                  ? "border-violet-500/50 bg-violet-500/15 text-violet-200"
                  : "border-zinc-800 bg-zinc-900/70 text-zinc-400 hover:text-zinc-200"
              }`}
            >
              All ({skills.length})
            </button>
            {availableDomains.map((domain) => (
              <button
                key={domain}
                type="button"
                onClick={() => setDomainFilter(domain)}
                className={`px-2.5 py-1 rounded-full text-xs font-medium whitespace-nowrap transition border ${
                  domainFilter === domain
                    ? "border-violet-500/50 bg-violet-500/15 text-violet-200"
                    : "border-zinc-800 bg-zinc-900/70 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {formatDomainLabel(domain)}
              </button>
            ))}
          </div>
        )}

        {/* Horizontal Category Filter Chips (Tools) */}
        {tab === "tools" && availableToolCategories.length > 1 && (
          <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar pb-0.5">
            <button
              type="button"
              onClick={() => setToolCategoryFilter("all")}
              className={`px-2.5 py-1 rounded-full text-xs font-medium whitespace-nowrap transition border ${
                toolCategoryFilter === "all"
                  ? "border-violet-500/50 bg-violet-500/15 text-violet-200"
                  : "border-zinc-800 bg-zinc-900/70 text-zinc-400 hover:text-zinc-200"
              }`}
            >
              All ({tools.length})
            </button>
            {availableToolCategories.map((cat) => (
              <button
                key={cat}
                type="button"
                onClick={() => setToolCategoryFilter(cat)}
                className={`px-2.5 py-1 rounded-full text-xs font-medium capitalize whitespace-nowrap transition border ${
                  toolCategoryFilter === cat
                    ? "border-violet-500/50 bg-violet-500/15 text-violet-200"
                    : "border-zinc-800 bg-zinc-900/70 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {cat}
              </button>
            ))}
          </div>
        )}
      </div>

      {/* PLAYBOOKS TAB — Adaptive Master-Detail */}
      {tab === "playbooks" && (
        <div className="lg:grid lg:grid-cols-12 lg:rounded-2xl lg:border lg:border-zinc-800 lg:bg-zinc-900/40 lg:overflow-hidden lg:h-[calc(100vh-15.5rem)] lg:min-h-[460px]">
          {/* Playbooks List (hidden on mobile when drilled into detail) */}
          <div
            className={`${
              isMobilePlaybookDetail ? "hidden lg:block" : "block"
            } lg:col-span-5 lg:border-r lg:border-zinc-800 lg:overflow-y-auto lg:p-3 space-y-2`}
          >
            {filteredSkills.length === 0 ? (
              <div className="rounded-xl border border-dashed border-zinc-800 p-8 text-center space-y-2">
                <p className="text-xs text-zinc-400">
                  No playbooks match your current filter.
                </p>
                {(searchQuery || domainFilter !== "all") && (
                  <button
                    type="button"
                    onClick={() => {
                      setSearchQuery("");
                      setDomainFilter("all");
                    }}
                    className="text-xs font-medium text-violet-300 hover:text-violet-200"
                  >
                    Reset filters
                  </button>
                )}
              </div>
            ) : (
              filteredSkills.map((sk) => {
                const isSelected = selectedSkill?.name === sk.name;
                const isLoadingThis = loadingSkillName === sk.name;
                const isTogglingThis = busyKey === `toggle-skill-${sk.name}`;
                return (
                  <div
                    key={sk.name}
                    className={`w-full rounded-xl border p-3 transition flex items-start justify-between gap-2.5 ${
                      isSelected
                        ? "border-violet-500/60 bg-violet-500/10"
                        : "border-zinc-800 bg-zinc-900/70 hover:border-zinc-700"
                    } ${!sk.enabled ? "opacity-60" : ""}`}
                  >
                    <button
                      type="button"
                      onClick={() => void handleSelectSkill(sk.name, true)}
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="flex items-center gap-1.5 flex-wrap">
                        <span className="font-mono text-xs font-semibold text-zinc-100 truncate">
                          {sk.name}
                        </span>
                        <span
                          className={`px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase tracking-wider ${
                            sk.scope === "global"
                              ? "bg-violet-500/15 text-violet-300"
                              : "bg-zinc-800 text-zinc-400"
                          }`}
                        >
                          {sk.scope === "global" ? "custom" : sk.scope}
                        </span>
                        {!sk.enabled && (
                          <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase tracking-wider bg-zinc-800/90 text-zinc-500">
                            disabled
                          </span>
                        )}
                      </div>
                      <p className="mt-1 text-xs text-zinc-400 line-clamp-2 leading-relaxed">
                        {sk.description}
                      </p>
                    </button>
                    <div className="shrink-0 flex items-center gap-1.5 mt-0.5">
                      <PlaybookSwitch
                        checked={sk.enabled}
                        disabled={isTogglingThis}
                        label={`${sk.enabled ? "Disable" : "Enable"} ${sk.name} playbook`}
                        onChange={() =>
                          void handleToggleSkillEnabled(sk.name, !sk.enabled)
                        }
                      />
                      <button
                        type="button"
                        onClick={() => void handleSelectSkill(sk.name, true)}
                        aria-label={`Open ${sk.name}`}
                        className="text-zinc-500 lg:hidden"
                      >
                        {isLoadingThis ? (
                          <Loader2 className="h-4 w-4 animate-spin text-violet-400" aria-hidden="true" />
                        ) : (
                          <ChevronRight className="h-4 w-4" aria-hidden="true" />
                        )}
                      </button>
                    </div>
                  </div>
                );
              })
            )}
          </div>

          {/* Playbook Detail Pane (full-width drill-down on mobile, sticky split pane on desktop) */}
          <div
            className={`${
              isMobilePlaybookDetail ? "flex" : "hidden lg:flex"
            } lg:col-span-7 flex-col min-h-0 lg:bg-zinc-900/70`}
          >
            {selectedSkill ? (
              <>
                {/* Mobile Drill-Down Back Bar */}
                <div className="lg:hidden sticky top-0 z-10 -mx-4 px-4 py-2.5 mb-3 border-b border-zinc-800 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2">
                  <button
                    type="button"
                    onClick={() => {
                      setMobileDetailOpen(false);
                      setConfirmDeleteSkill(null);
                    }}
                    className="inline-flex items-center gap-1 text-xs font-medium text-violet-300 hover:text-violet-200 py-0.5"
                  >
                    <ChevronLeft className="h-4 w-4" aria-hidden="true" />
                    Playbooks
                  </button>
                  <SegmentedControl
                    size="sm"
                    ariaLabel="Playbook view format"
                    value={showRawSkill ? "raw" : "formatted"}
                    onChange={(v) => setShowRawSkill(v === "raw")}
                    options={[
                      { value: "formatted", label: "Formatted" },
                      { value: "raw", label: "Raw" },
                    ]}
                  />
                </div>

                {/* Desktop Detail Header */}
                <div className="hidden lg:flex items-start justify-between gap-3 p-4 border-b border-zinc-800 shrink-0">
                  <div className="min-w-0">
                    <div className="flex items-center gap-2 flex-wrap">
                      <h3 className="font-mono text-sm font-semibold text-zinc-100 truncate">
                        {selectedSkill.name}
                      </h3>
                      <span
                        className={`px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase tracking-wider ${
                          selectedSkill.scope === "global"
                            ? "bg-violet-500/15 text-violet-300"
                            : "bg-zinc-800 text-zinc-300"
                        }`}
                      >
                        {selectedSkill.scope === "global"
                          ? "custom"
                          : selectedSkill.scope}
                      </span>
                      <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] bg-zinc-800/80 text-zinc-400">
                        {formatDomainLabel(selectedSkill.domain)}
                      </span>
                      {!selectedSkill.enabled && (
                        <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase tracking-wider bg-zinc-800/90 text-zinc-500">
                          disabled
                        </span>
                      )}
                    </div>
                    <p className="text-xs text-zinc-400 mt-1 leading-relaxed">
                      {selectedSkill.description}
                    </p>
                  </div>
                  <div className="flex items-center gap-2.5 shrink-0">
                    <SegmentedControl
                      size="sm"
                      ariaLabel="Playbook view format"
                      value={showRawSkill ? "raw" : "formatted"}
                      onChange={(v) => setShowRawSkill(v === "raw")}
                      options={[
                        { value: "formatted", label: "Formatted" },
                        { value: "raw", label: "Raw" },
                      ]}
                    />
                    <div className="flex items-center gap-1.5">
                      <span className="text-[0.6875rem] text-zinc-400">
                        {selectedSkill.enabled ? "Enabled" : "Disabled"}
                      </span>
                      <PlaybookSwitch
                        checked={selectedSkill.enabled}
                        disabled={
                          busyKey === `toggle-skill-${selectedSkill.name}`
                        }
                        label={`${selectedSkill.enabled ? "Disable" : "Enable"} ${selectedSkill.name} playbook`}
                        onChange={() =>
                          void handleToggleSkillEnabled(
                            selectedSkill.name,
                            !selectedSkill.enabled,
                          )
                        }
                      />
                    </div>
                    {selectedSkill.scope === "global" &&
                      (confirmDeleteSkill === selectedSkill.name ? (
                        <InlineConfirm
                          confirmLabel="Confirm"
                          busy={busyKey === `del-skill-${selectedSkill.name}`}
                          onConfirm={() =>
                            void handleDeleteSkill(selectedSkill.name)
                          }
                          onCancel={() => setConfirmDeleteSkill(null)}
                        />
                      ) : (
                        <button
                          type="button"
                          onClick={() =>
                            setConfirmDeleteSkill(selectedSkill.name)
                          }
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-rose-300 border border-rose-500/30 hover:bg-rose-500/10 transition"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          Delete
                        </button>
                      ))}
                  </div>
                </div>

                {/* Detail Body (natural scroll on mobile, pane scroll on desktop) */}
                <div className="flex-1 lg:overflow-y-auto lg:p-4 space-y-3.5">
                  {/* Mobile Title & Description */}
                  <div className="lg:hidden space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <h3 className="font-mono text-sm font-semibold text-zinc-100 truncate">
                        {selectedSkill.name}
                      </h3>
                      <PlaybookSwitch
                        checked={selectedSkill.enabled}
                        disabled={
                          busyKey === `toggle-skill-${selectedSkill.name}`
                        }
                        label={`${selectedSkill.enabled ? "Disable" : "Enable"} ${selectedSkill.name} playbook`}
                        onChange={() =>
                          void handleToggleSkillEnabled(
                            selectedSkill.name,
                            !selectedSkill.enabled,
                          )
                        }
                      />
                    </div>
                    <div className="flex items-center gap-1.5 flex-wrap">
                      <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] bg-zinc-800 text-zinc-400">
                        {formatDomainLabel(selectedSkill.domain)}
                      </span>
                      <span
                        className={`px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase tracking-wider ${
                          selectedSkill.scope === "global"
                            ? "bg-violet-500/15 text-violet-300"
                            : "bg-zinc-800 text-zinc-300"
                        }`}
                      >
                        {selectedSkill.scope === "global"
                          ? "custom"
                          : selectedSkill.scope}
                      </span>
                      {!selectedSkill.enabled && (
                        <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase tracking-wider bg-zinc-800/90 text-zinc-500">
                          disabled
                        </span>
                      )}
                    </div>
                    <p className="text-xs text-zinc-400 leading-relaxed">
                      {selectedSkill.description}
                    </p>
                  </div>

                  {/* Disabled Status Note */}
                  {!selectedSkill.enabled && (
                    <div className="rounded-lg border border-zinc-800 bg-zinc-950/70 px-3 py-2 text-xs text-zinc-400 flex items-center gap-2">
                      <Info className="h-3.5 w-3.5 text-zinc-500 shrink-0" aria-hidden="true" />
                      <span>
                        Disabled — excluded from auto-matching and agent system
                        prompts.
                      </span>
                    </div>
                  )}

                  {/* Role & Tool Tags */}
                  <div className="flex flex-wrap gap-1.5">
                    {selectedSkill.roles.map((r) => (
                      <span
                        key={r}
                        className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[0.6875rem]"
                      >
                        role:{r}
                      </span>
                    ))}
                    {selectedSkill.recommended_tools.map((t) => (
                      <span
                        key={t}
                        className="px-2 py-0.5 rounded-md bg-zinc-800 text-zinc-300 font-mono text-[0.6875rem]"
                      >
                        {t}
                      </span>
                    ))}
                  </div>

                  {/* Markdown / Raw Instructions */}
                  {showRawSkill ? (
                    <pre className="rounded-xl border border-zinc-800 bg-zinc-950 p-3.5 text-xs text-zinc-200 whitespace-pre-wrap font-mono overflow-x-auto leading-relaxed">
                      {selectedSkill.instructions}
                    </pre>
                  ) : (
                    <div className="rounded-xl border border-zinc-800 bg-zinc-950 p-4">
                      <MarkdownContent
                        content={selectedSkill.instructions}
                        compact
                      />
                    </div>
                  )}

                  {/* Mobile Delete Custom Skill */}
                  {selectedSkill.scope === "global" && (
                    <div className="lg:hidden pt-1">
                      {confirmDeleteSkill === selectedSkill.name ? (
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() =>
                              void handleDeleteSkill(selectedSkill.name)
                            }
                            disabled={
                              busyKey === `del-skill-${selectedSkill.name}`
                            }
                            className="flex-1 py-2 rounded-xl text-xs font-medium bg-rose-600 hover:bg-rose-500 text-white"
                          >
                            Confirm Delete
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteSkill(null)}
                            className="px-4 py-2 rounded-xl text-xs font-medium border border-zinc-800 bg-zinc-900 text-zinc-300"
                          >
                            Cancel
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          onClick={() =>
                            setConfirmDeleteSkill(selectedSkill.name)
                          }
                          className="w-full inline-flex items-center justify-center gap-1.5 py-2 rounded-xl text-xs font-medium text-rose-300 border border-rose-500/30 bg-rose-500/10"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          Delete Custom Playbook
                        </button>
                      )}
                    </div>
                  )}
                </div>
              </>
            ) : (
              <div className="flex-1 flex flex-col items-center justify-center text-center text-zinc-500 p-10">
                <BookOpen className="h-8 w-8 mb-2 opacity-50" aria-hidden="true" />
                <p className="text-xs max-w-xs">
                  Select any playbook to inspect its SKILL.md workflow, roles,
                  and recommended tools.
                </p>
              </div>
            )}
          </div>
        </div>
      )}

      {/* TOOLS TAB */}
      {tab === "tools" && (
        <div>
          {filteredTools.length === 0 ? (
            <div className="rounded-xl border border-dashed border-zinc-800 p-8 text-center space-y-2">
              <p className="text-xs text-zinc-400">
                No tools match your current filter.
              </p>
              {(searchQuery || toolCategoryFilter !== "all") && (
                <button
                  type="button"
                  onClick={() => {
                    setSearchQuery("");
                    setToolCategoryFilter("all");
                  }}
                  className="text-xs font-medium text-violet-300 hover:text-violet-200"
                >
                  Reset filters
                </button>
              )}
            </div>
          ) : (
            <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
              {filteredTools.map((tool) => (
                <div
                  key={tool.name}
                  className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-3.5 flex flex-col justify-between gap-2.5"
                >
                  <div className="space-y-1.5">
                    <div className="flex items-start justify-between gap-2">
                      <span className="font-mono text-xs font-semibold text-zinc-100 break-all">
                        {tool.name}
                      </span>
                      <div className="flex flex-wrap items-center justify-end gap-1 shrink-0">
                        <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] uppercase bg-zinc-800 text-zinc-300">
                          {tool.category}
                        </span>
                        {["file", "git", "run_shell", "memory"].includes(
                          tool.name,
                        ) ? (
                          <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] bg-violet-500/15 text-violet-300">
                            scoped
                          </span>
                        ) : (
                          (tool.permissions && tool.permissions.length > 0
                            ? tool.permissions
                            : ([
                                tool.read_only ? "read" : "write",
                              ] as ToolPermission[])
                          ).map((perm) => (
                            <span
                              key={perm}
                              className={`px-1.5 py-0.5 rounded-md text-[0.625rem] ${
                                TOOL_PERMISSION_BADGE_STYLES[perm] ??
                                "bg-zinc-800 text-zinc-300"
                              }`}
                            >
                              {perm}
                            </span>
                          ))
                        )}
                      </div>
                    </div>
                    <p className="text-xs text-zinc-400 leading-relaxed">
                      {tool.description}
                    </p>
                  </div>
                  <div className="flex items-center justify-between gap-2 pt-2 border-t border-zinc-800/70 text-[0.6875rem] text-zinc-500">
                    <span className="truncate">
                      Roles: {tool.allowed_roles.join(", ")}
                    </span>
                    <div className="flex items-center gap-1.5 shrink-0">
                      {tool.mcp_server && (
                        <span className="font-mono text-violet-300">
                          mcp:{tool.mcp_server}
                        </span>
                      )}
                      {tool.requires_code_exec && (
                        <span className="inline-flex items-center gap-1 text-amber-300">
                          <Terminal className="h-3 w-3" aria-hidden="true" />
                          exec
                        </span>
                      )}
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* SCOPED PERMISSIONS TAB */}
      {tab === "permissions" && (
        <PermissionsPanel activeWorkspaceId={activeWorkspaceId} />
      )}

      {/* WORKSPACE MEMORY TAB */}
      {tab === "memory" && (
        <MemoryWorkspace
          ref={memoryWorkspaceRef}
          daemonPort={daemonPort}
          workspaceId={activeWorkspaceId}
          workspaceName={activeWorkspaceName}
          variant="standalone"
          onStatusNotice={(msg) => setNotice(msg)}
          onCountChange={setMemoryCount}
        />
      )}

      {/* MCP SERVERS TAB */}
      {tab === "mcp" && (
        <div className="space-y-2.5">
          {mcpServers.length === 0 ? (
            <div className="rounded-2xl border border-dashed border-zinc-800 p-8 text-center space-y-3">
              <Plug className="h-7 w-7 mx-auto text-zinc-600" aria-hidden="true" />
              <div className="space-y-1">
                <p className="text-xs font-medium text-zinc-300">
                  No MCP servers configured yet
                </p>
                <p className="text-xs text-zinc-500 max-w-sm mx-auto">
                  Connect any Stdio subprocess or Streamable HTTP MCP server to
                  expose external tools to Symphony agents.
                </p>
              </div>
              <button
                type="button"
                onClick={() => setShowAddMcp(true)}
                className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                Connect MCP Server
              </button>
            </div>
          ) : (
            mcpServers.map(({ config, status }) => (
              <div
                key={config.name}
                className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-3.5 flex flex-col sm:flex-row sm:items-center justify-between gap-3"
              >
                <div className="space-y-1 min-w-0">
                  <div className="flex items-center gap-2 flex-wrap">
                    {status.connected ? (
                      <CheckCircle2 className="h-4 w-4 text-emerald-400 shrink-0" aria-hidden="true" />
                    ) : (
                      <XCircle className="h-4 w-4 text-rose-400 shrink-0" aria-hidden="true" />
                    )}
                    <span className="font-mono text-xs font-semibold text-zinc-100">
                      {config.name}
                    </span>
                    <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] bg-zinc-800 text-zinc-300">
                      {config.transport.type} · {status.tools_count} tools
                    </span>
                  </div>
                  <p className="font-mono text-[0.6875rem] text-zinc-500 truncate">
                    {formatTransportSummary(config.transport)}
                  </p>
                  {status.last_error && (
                    <p className="text-[0.6875rem] text-rose-300">
                      {status.last_error}
                    </p>
                  )}
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  <button
                    type="button"
                    onClick={() => void handleRefreshMcp(config.name)}
                    disabled={busyKey === `refresh-mcp-${config.name}`}
                    className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg text-xs border border-zinc-700 text-zinc-300 hover:bg-zinc-800 transition"
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${
                        busyKey === `refresh-mcp-${config.name}`
                          ? "animate-spin"
                          : ""
                      }`}
                    />
                    Reconnect
                  </button>
                  {confirmDeleteMcp === config.name ? (
                    <InlineConfirm
                      confirmLabel="Confirm"
                      busy={busyKey === `del-mcp-${config.name}`}
                      onConfirm={() => void handleDeleteMcp(config.name)}
                      onCancel={() => setConfirmDeleteMcp(null)}
                    />
                  ) : (
                    <button
                      type="button"
                      onClick={() => setConfirmDeleteMcp(config.name)}
                      className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg text-xs border border-rose-500/30 text-rose-300 hover:bg-rose-500/10 transition"
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                      Remove
                    </button>
                  )}
                </div>
              </div>
            ))
          )}
        </div>
      )}

      {/* NEW SKILL SHEET / DRAWER */}
      {showNewSkill && (
        <div
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
          onClick={() => setShowNewSkill(false)}
        >
          <div
            className="w-full md:max-w-lg max-h-[85dvh] md:max-h-none md:h-full rounded-t-3xl md:rounded-none border-t md:border-t-0 md:border-l border-zinc-800 bg-zinc-900 flex flex-col shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="md:hidden w-10 h-1 rounded-full bg-zinc-700 mx-auto mt-2.5 shrink-0" />
            <div className="px-4 py-3.5 border-b border-zinc-800 flex items-center justify-between gap-2 shrink-0">
              <h3 className="text-sm font-semibold text-zinc-100 flex items-center gap-1.5">
                <Sparkles className="h-4 w-4 text-violet-400" aria-hidden="true" />
                New SKILL.md Playbook
              </h3>
              <button
                type="button"
                onClick={() => setShowNewSkill(false)}
                aria-label="Close new playbook sheet"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <div className="p-4 space-y-3.5 overflow-y-auto flex-1">
              <div className="space-y-1">
                <label
                  htmlFor="new-playbook-slug"
                  className="text-xs font-medium text-zinc-400"
                >
                  Playbook slug
                </label>
                <input
                  id="new-playbook-slug"
                  type="text"
                  value={newSkillName}
                  onChange={(e) => {
                    const val = e.target.value;
                    setNewSkillName(val);
                    setNewSkillBody((prev) =>
                      prev.replace(
                        /^name:\s*.*$/m,
                        `name: ${val.trim() || "my-custom-skill"}`,
                      ),
                    );
                  }}
                  placeholder="skill-slug-name"
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
              <div className="space-y-1">
                <label
                  htmlFor="new-playbook-body"
                  className="text-xs font-medium text-zinc-400"
                >
                  SKILL.md contents
                </label>
                <textarea
                  id="new-playbook-body"
                  rows={12}
                  value={newSkillBody}
                  onChange={(e) => setNewSkillBody(e.target.value)}
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 p-3 text-xs text-zinc-100 font-mono leading-relaxed focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
            </div>

            <div className="px-4 py-3 border-t border-zinc-800 safe-bottom flex items-center justify-end gap-2 shrink-0">
              <button
                type="button"
                onClick={() => setShowNewSkill(false)}
                className="px-3.5 py-2 rounded-lg text-xs font-medium border border-zinc-700 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleSaveCustomSkill()}
                disabled={busyKey === "save-skill"}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
              >
                {busyKey === "save-skill" && (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                )}
                Save Playbook
              </button>
            </div>
          </div>
        </div>
      )}

      {/* ADD MCP SERVER SHEET / DRAWER */}
      {showAddMcp && (
        <div
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
          onClick={() => setShowAddMcp(false)}
        >
          <div
            className="w-full md:max-w-md max-h-[85dvh] md:max-h-none md:h-full rounded-t-3xl md:rounded-none border-t md:border-t-0 md:border-l border-zinc-800 bg-zinc-900 flex flex-col shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="md:hidden w-10 h-1 rounded-full bg-zinc-700 mx-auto mt-2.5 shrink-0" />
            <div className="px-4 py-3.5 border-b border-zinc-800 flex items-center justify-between gap-2 shrink-0">
              <h3 className="text-sm font-semibold text-zinc-100 flex items-center gap-1.5">
                <Plug className="h-4 w-4 text-violet-400" aria-hidden="true" />
                Connect MCP Server
              </h3>
              <button
                type="button"
                onClick={() => setShowAddMcp(false)}
                aria-label="Close connect MCP sheet"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <div className="p-4 space-y-3.5 overflow-y-auto flex-1">
              <div className="space-y-1">
                <label
                  htmlFor="mcp-server-name"
                  className="text-xs font-medium text-zinc-400"
                >
                  Server name
                </label>
                <input
                  id="mcp-server-name"
                  type="text"
                  value={mcpName}
                  onChange={(e) => setMcpName(e.target.value)}
                  placeholder="e.g. github, postgres, filesystem"
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <div className="space-y-1">
                <label
                  htmlFor="mcp-transport"
                  className="text-xs font-medium text-zinc-400"
                >
                  Transport
                </label>
                <select
                  id="mcp-transport"
                  value={mcpType}
                  onChange={(e) =>
                    setMcpType(e.target.value as "stdio" | "http")
                  }
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                >
                  <option value="stdio">Stdio Subprocess</option>
                  <option value="http">Streamable HTTP</option>
                </select>
              </div>

              {mcpType === "stdio" ? (
                <>
                  <div className="space-y-1">
                    <label
                      htmlFor="mcp-command"
                      className="text-xs font-medium text-zinc-400"
                    >
                      Command
                    </label>
                    <input
                      id="mcp-command"
                      type="text"
                      value={mcpCommand}
                      onChange={(e) => setMcpCommand(e.target.value)}
                      placeholder="npx, uvx, python3"
                      className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                  </div>
                  <div className="space-y-1">
                    <label
                      htmlFor="mcp-args"
                      className="text-xs font-medium text-zinc-400"
                    >
                      Arguments (space separated)
                    </label>
                    <input
                      id="mcp-args"
                      type="text"
                      value={mcpArgs}
                      onChange={(e) => setMcpArgs(e.target.value)}
                      placeholder="-y @modelcontextprotocol/server-filesystem ."
                      className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                  </div>
                </>
              ) : (
                <div className="space-y-1">
                  <label
                    htmlFor="mcp-endpoint-url"
                    className="text-xs font-medium text-zinc-400"
                  >
                    Endpoint URL
                  </label>
                  <input
                    id="mcp-endpoint-url"
                    type="text"
                    value={mcpUrl}
                    onChange={(e) => setMcpUrl(e.target.value)}
                    placeholder="https://example.com/mcp"
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                </div>
              )}
            </div>

            <div className="px-4 py-3 border-t border-zinc-800 safe-bottom flex items-center justify-end gap-2 shrink-0">
              <button
                type="button"
                onClick={() => setShowAddMcp(false)}
                className="px-3.5 py-2 rounded-lg text-xs font-medium border border-zinc-700 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleAddMcpServer()}
                disabled={busyKey === "add-mcp"}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
              >
                {busyKey === "add-mcp" ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                ) : (
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                Connect Server
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
