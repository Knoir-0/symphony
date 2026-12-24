import { useMemo, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Loader2,
  Plug,
  Plus,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import type {
  AgentToolDefinition,
  McpServerView,
  McpTransport,
  SkillSummary,
  ToolPermission,
} from "../../types";
import { MetaTag, StatusDot, type SemanticTone } from "../ui/Badge";
import { SegmentedControl } from "../ui/SegmentedControl";
import { Switch } from "../ui/Switch";

export type SkillsTab = "playbooks" | "tools" | "mcp";
export type McpStatusFilter = "all" | "connected" | "offline";

export const TOOL_PERMISSION_BADGE_STYLES: Record<ToolPermission, string> = {
  read: "bg-emerald-500/15 text-emerald-300",
  write: "bg-amber-500/15 text-amber-300",
  execute: "bg-amber-500/15 text-amber-300",
  delete: "bg-rose-500/15 text-rose-300",
  network: "bg-violet-500/15 text-violet-300",
  external: "bg-violet-500/15 text-violet-300",
};

export const SCOPED_TOOL_NAMES = new Set(["file", "git", "run_shell", "memory"]);

export const DOMAIN_LABELS: Record<string, string> = {
  core_engineering: "Core",
  language_stack: "Languages",
  quality_security: "Security & Quality",
  git_docs_ops: "Git & Ops",
  custom: "Custom",
};

export function formatDomainLabel(domain: string): string {
  if (DOMAIN_LABELS[domain]) return DOMAIN_LABELS[domain];
  return domain
    .split(/[_-]+/)
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(" ");
}

export function formatTransportSummary(transport: McpTransport): string {
  if (transport.type === "stdio") {
    const args = transport.args?.length ? ` ${transport.args.join(" ")}` : "";
    return `${transport.command}${args}`;
  }
  return transport.url;
}

export function getToolPermissions(
  tool: AgentToolDefinition,
): ToolPermission[] {
  if (tool.permissions && tool.permissions.length > 0) {
    return tool.permissions;
  }
  return [tool.read_only ? "read" : "write"];
}

export function getToolDotTone(tool: AgentToolDefinition): SemanticTone {
  if (tool.enabled === false) return "neutral";
  if (SCOPED_TOOL_NAMES.has(tool.name) || tool.mcp_server) return "violet";
  const perms = getToolPermissions(tool);
  if (perms.includes("delete")) return "rose";
  if (perms.includes("write") || perms.includes("execute")) return "amber";
  if (perms.includes("read")) return "emerald";
  return "violet";
}

export interface IntelligenceRailPanelProps {
  variant: "desktop" | "mobile";
  tab: SkillsTab;
  skills: SkillSummary[];
  tools: AgentToolDefinition[];
  mcpServers: McpServerView[];
  selectedSkillName: string | null;
  selectedToolName: string | null;
  selectedMcpName: string | null;
  isCreating: boolean;
  loadingSkillName: string | null;
  loading: boolean;
  busyKey: string | null;
  searchQuery: string;
  domainFilter: string;
  toolCategoryFilter: string;
  mcpStatusFilter: McpStatusFilter;
  enabledSkillsCount: number;
  enabledToolsCount: number;
  connectedMcpCount: number;
  onTabChange: (tab: SkillsTab) => void;
  onSetSearchQuery: (query: string) => void;
  onSetDomainFilter: (domain: string) => void;
  onSetToolCategoryFilter: (category: string) => void;
  onSetMcpStatusFilter: (status: McpStatusFilter) => void;
  onSelectSkill: (name: string) => void;
  onToggleSkillEnabled: (name: string, nextEnabled: boolean) => void;
  onSelectTool: (name: string) => void;
  onToggleToolEnabled: (name: string, nextEnabled: boolean) => void;
  onSelectMcp: (name: string) => void;
  onToggleMcpEnabled: (server: McpServerView, nextEnabled: boolean) => void;
  onCreatePlaybook: (domain?: string) => void;
  onCreateCustomTool: () => void;
  onCreateMcp: () => void;
  onRefresh: () => void;
}

export function IntelligenceRailPanel({
  variant,
  tab,
  skills,
  tools,
  mcpServers,
  selectedSkillName,
  selectedToolName,
  selectedMcpName,
  isCreating,
  loadingSkillName,
  loading,
  busyKey,
  searchQuery,
  domainFilter,
  toolCategoryFilter,
  mcpStatusFilter,
  enabledSkillsCount,
  enabledToolsCount,
  connectedMcpCount,
  onTabChange,
  onSetSearchQuery,
  onSetDomainFilter,
  onSetToolCategoryFilter,
  onSetMcpStatusFilter,
  onSelectSkill,
  onToggleSkillEnabled,
  onSelectTool,
  onToggleToolEnabled,
  onSelectMcp,
  onToggleMcpEnabled,
  onCreatePlaybook,
  onCreateCustomTool,
  onCreateMcp,
  onRefresh,
}: IntelligenceRailPanelProps) {
  const isMobile = variant === "mobile";
  const [collapsedDomains, setCollapsedDomains] = useState<
    Record<string, boolean>
  >({});

  const normalizedQuery = searchQuery.trim().toLowerCase();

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
    return skills.filter((s) => {
      if (domainFilter !== "all" && s.domain !== domainFilter) return false;
      if (!normalizedQuery) return true;
      return (
        s.name.toLowerCase().includes(normalizedQuery) ||
        s.description.toLowerCase().includes(normalizedQuery) ||
        s.domain.toLowerCase().includes(normalizedQuery)
      );
    });
  }, [skills, normalizedQuery, domainFilter]);

  const groupedSkills = useMemo(() => {
    const byDomain = new Map<string, SkillSummary[]>();
    for (const sk of filteredSkills) {
      const key = sk.domain || "custom";
      const list = byDomain.get(key);
      if (list) list.push(sk);
      else byDomain.set(key, [sk]);
    }
    return Array.from(byDomain.entries()).map(([domain, items]) => ({
      domain,
      label: formatDomainLabel(domain),
      items,
    }));
  }, [filteredSkills]);

  const filteredTools = useMemo(() => {
    return tools.filter((t) => {
      if (toolCategoryFilter !== "all" && t.category !== toolCategoryFilter) {
        return false;
      }
      if (!normalizedQuery) return true;
      return (
        t.name.toLowerCase().includes(normalizedQuery) ||
        t.description.toLowerCase().includes(normalizedQuery) ||
        t.category.toLowerCase().includes(normalizedQuery) ||
        (t.mcp_server?.toLowerCase().includes(normalizedQuery) ?? false)
      );
    });
  }, [tools, normalizedQuery, toolCategoryFilter]);

  const filteredMcpServers = useMemo(() => {
    return mcpServers.filter(({ config, status }) => {
      if (mcpStatusFilter === "connected" && !status.connected) return false;
      if (mcpStatusFilter === "offline" && status.connected) return false;
      if (!normalizedQuery) return true;
      return (
        config.name.toLowerCase().includes(normalizedQuery) ||
        config.transport.type.toLowerCase().includes(normalizedQuery) ||
        formatTransportSummary(config.transport)
          .toLowerCase()
          .includes(normalizedQuery)
      );
    });
  }, [mcpServers, normalizedQuery, mcpStatusFilter]);

  const toggleDomainGroup = (domain: string) => {
    setCollapsedDomains((prev) => ({ ...prev, [domain]: !prev[domain] }));
  };

  const modeTabs: ReadonlyArray<{
    id: SkillsTab;
    label: string;
    count: number;
  }> = [
    { id: "playbooks", label: "Playbooks", count: skills.length },
    { id: "tools", label: "Tools", count: tools.length },
    { id: "mcp", label: "MCP", count: mcpServers.length },
  ];

  return (
    <div className="flex flex-col flex-1 min-h-0">
      {/* Rail Top: Mode Switcher + Full-Width Search + Filter Chips */}
      <div
        className={`${
          isMobile ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
        } space-y-2 shrink-0 border-b border-zinc-800/70`}
      >
        <SegmentedControl
          size="sm"
          fullWidth
          ariaLabel="Intelligence sections"
          value={tab}
          onChange={onTabChange}
          options={modeTabs.map((item) => ({
            value: item.id,
            label: item.label,
            badge: item.count,
          }))}
        />

        <div className="relative flex items-center">
          <label
            htmlFor={`intelligence-filter-${variant}`}
            className="sr-only"
          >
            Filter {tab}
          </label>
          <Search
            className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
            aria-hidden="true"
          />
          <input
            id={`intelligence-filter-${variant}`}
            type="text"
            value={searchQuery}
            onChange={(e) => onSetSearchQuery(e.target.value)}
            placeholder={
              tab === "mcp" ? "Filter MCP servers…" : `Filter ${tab}…`
            }
            className={`w-full min-w-0 rounded-full border border-zinc-800 bg-zinc-950/80 pl-8 pr-7 ${
              isMobile ? "h-9" : "h-8"
            } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
          />
          {searchQuery && (
            <button
              type="button"
              onClick={() => onSetSearchQuery("")}
              aria-label="Clear filter"
              className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>

        {/* Domain / Category / Status Filter Chips */}
        {tab === "playbooks" && availableDomains.length > 1 && (
          <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
            <button
              type="button"
              onClick={() => onSetDomainFilter("all")}
              className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                domainFilter === "all"
                  ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                  : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
              }`}
            >
              <span>All</span>
              <span className="font-mono text-[0.625rem] opacity-80">
                {skills.length}
              </span>
            </button>
            {availableDomains.map((domain) => {
              const count = skills.filter((s) => s.domain === domain).length;
              const active = domainFilter === domain;
              return (
                <button
                  key={domain}
                  type="button"
                  onClick={() => onSetDomainFilter(domain)}
                  className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                    active
                      ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                      : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                  }`}
                >
                  <span>{formatDomainLabel(domain)}</span>
                  <span className="font-mono text-[0.625rem] opacity-80">
                    {count}
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {tab === "tools" && availableToolCategories.length > 1 && (
          <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
            <button
              type="button"
              onClick={() => onSetToolCategoryFilter("all")}
              className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                toolCategoryFilter === "all"
                  ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                  : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
              }`}
            >
              <span>All</span>
              <span className="font-mono text-[0.625rem] opacity-80">
                {tools.length}
              </span>
            </button>
            {availableToolCategories.map((cat) => {
              const count = tools.filter((t) => t.category === cat).length;
              const active = toolCategoryFilter === cat;
              return (
                <button
                  key={cat}
                  type="button"
                  onClick={() => onSetToolCategoryFilter(cat)}
                  className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium capitalize border transition shrink-0 ${
                    active
                      ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                      : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                  }`}
                >
                  <span>{cat}</span>
                  <span className="font-mono text-[0.625rem] opacity-80">
                    {count}
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {tab === "mcp" && mcpServers.length > 0 && (
          <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
            {(
              [
                { id: "all", label: "All", count: mcpServers.length },
                {
                  id: "connected",
                  label: "Connected",
                  count: connectedMcpCount,
                },
                {
                  id: "offline",
                  label: "Offline",
                  count: Math.max(0, mcpServers.length - connectedMcpCount),
                },
              ] as const
            ).map((chip) => {
              const active = mcpStatusFilter === chip.id;
              return (
                <button
                  key={chip.id}
                  type="button"
                  onClick={() => onSetMcpStatusFilter(chip.id)}
                  className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                    active
                      ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                      : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                  }`}
                >
                  <span>{chip.label}</span>
                  <span className="font-mono text-[0.625rem] opacity-80">
                    {chip.count}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>

      {/* Scrollable Rail List */}
      <div
        className={`flex-1 overflow-y-auto min-h-0 ${
          isMobile ? "px-3 py-3 space-y-3" : "px-2.5 py-2 space-y-3"
        }`}
      >
        {/* PLAYBOOKS LIST */}
        {tab === "playbooks" &&
          (filteredSkills.length === 0 ? (
            <div className="p-6 text-center space-y-2">
              <p className="text-xs text-zinc-500">
                No playbooks match your filter.
              </p>
              {(searchQuery || domainFilter !== "all") && (
                <button
                  type="button"
                  onClick={() => {
                    onSetSearchQuery("");
                    onSetDomainFilter("all");
                  }}
                  className="text-xs font-medium text-violet-300 hover:text-violet-200"
                >
                  Reset filters
                </button>
              )}
            </div>
          ) : (
            groupedSkills.map(({ domain, label, items }) => {
              const isCollapsed = Boolean(collapsedDomains[domain]);
              return (
                <div key={domain} className="space-y-0.5">
                  <div className="group flex items-center justify-between gap-1 px-1.5 py-1 rounded-lg hover:bg-zinc-800/40 transition">
                    <button
                      type="button"
                      onClick={() => toggleDomainGroup(domain)}
                      aria-expanded={!isCollapsed}
                      className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                    >
                      {isCollapsed ? (
                        <ChevronRight
                          className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                          aria-hidden="true"
                        />
                      ) : (
                        <ChevronDown
                          className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                          aria-hidden="true"
                        />
                      )}
                      <span className="text-xs font-semibold text-zinc-200 truncate">
                        {label}
                      </span>
                      <span className="text-[0.6875rem] font-mono text-zinc-500 shrink-0">
                        {items.length}
                      </span>
                    </button>
                    {domain === "custom" && (
                      <button
                        type="button"
                        onClick={() => onCreatePlaybook(domain)}
                        title="New custom playbook"
                        aria-label="New custom playbook"
                        className={`${
                          isMobile
                            ? "opacity-100"
                            : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
                        } p-1 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition shrink-0`}
                      >
                        <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    )}
                  </div>

                  {!isCollapsed && (
                    <div className="pl-2 space-y-0.5">
                      {items.map((sk) => {
                        const isSelected =
                          !isMobile &&
                          !isCreating &&
                          selectedSkillName === sk.name;
                        const isLoadingThis = loadingSkillName === sk.name;
                        const isTogglingThis =
                          busyKey === `toggle-skill-${sk.name}`;
                        return (
                          <div
                            key={sk.name}
                            onClick={() => onSelectSkill(sk.name)}
                            className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
                              isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                            } ${
                              isSelected
                                ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
                                : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
                            } ${!sk.enabled ? "opacity-65" : ""}`}
                          >
                            <div className="flex items-center gap-2 min-w-0 flex-1">
                              <span className="inline-flex shrink-0">
                                <StatusDot
                                  tone={sk.enabled ? "emerald" : "neutral"}
                                  className={
                                    !sk.enabled ? "text-zinc-600" : ""
                                  }
                                />
                              </span>
                              <div className="min-w-0 flex-1">
                                <div className="flex items-center gap-1.5 min-w-0">
                                  <span className="font-mono text-xs font-medium text-zinc-100 truncate">
                                    {sk.name}
                                  </span>
                                  {sk.scope === "global" && (
                                    <MetaTag tone="violet">custom</MetaTag>
                                  )}
                                </div>
                                <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5 leading-tight">
                                  {sk.description}
                                </div>
                              </div>
                            </div>

                            <div
                              className="flex items-center gap-1.5 shrink-0"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <Switch
                                size="sm"
                                checked={sk.enabled}
                                disabled={isTogglingThis}
                                label={`${sk.enabled ? "Disable" : "Enable"} ${sk.name} playbook`}
                                onChange={() =>
                                  onToggleSkillEnabled(sk.name, !sk.enabled)
                                }
                              />
                              {isMobile &&
                                (isLoadingThis ? (
                                  <Loader2
                                    className="h-3.5 w-3.5 animate-spin text-violet-400 shrink-0"
                                    aria-hidden="true"
                                  />
                                ) : (
                                  <ChevronRight
                                    className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                                    aria-hidden="true"
                                  />
                                ))}
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })
          ))}

        {/* TOOLS LIST */}
        {tab === "tools" &&
          (filteredTools.length === 0 ? (
            <div className="p-6 text-center space-y-2">
              <p className="text-xs text-zinc-500">
                No tools match your filter.
              </p>
              {(searchQuery || toolCategoryFilter !== "all") && (
                <button
                  type="button"
                  onClick={() => {
                    onSetSearchQuery("");
                    onSetToolCategoryFilter("all");
                  }}
                  className="text-xs font-medium text-violet-300 hover:text-violet-200"
                >
                  Reset filters
                </button>
              )}
            </div>
          ) : (
            <div className="space-y-0.5">
              {filteredTools.map((tool) => {
                const isSelected = !isMobile && selectedToolName === tool.name;
                const isScoped = SCOPED_TOOL_NAMES.has(tool.name);
                const primaryPerm = getToolPermissions(tool)[0];
                const isEnabled = tool.enabled !== false;
                const isBuiltin = !tool.mcp_server;
                const isTogglingThis = busyKey === `toggle-tool-${tool.name}`;
                return (
                  <div
                    key={tool.name}
                    onClick={() => onSelectTool(tool.name)}
                    className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
                      isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                    } ${
                      isSelected
                        ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
                        : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
                    } ${!isEnabled ? "opacity-65" : ""}`}
                  >
                    <div className="flex items-center gap-2 min-w-0 flex-1">
                      <span className="inline-flex shrink-0">
                        <StatusDot
                          tone={getToolDotTone(tool)}
                          className={!isEnabled ? "text-zinc-600" : ""}
                        />
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5 min-w-0">
                          <span className="font-mono text-xs font-medium text-zinc-100 truncate">
                            {tool.name}
                          </span>
                          {tool.category === "custom" ? (
                            <MetaTag tone="violet">custom</MetaTag>
                          ) : isScoped ? (
                            <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] bg-violet-500/15 text-violet-300 shrink-0">
                              scoped
                            </span>
                          ) : (
                            <span
                              className={`px-1.5 py-0.5 rounded-md text-[0.625rem] shrink-0 ${
                                TOOL_PERMISSION_BADGE_STYLES[primaryPerm] ??
                                "bg-zinc-800 text-zinc-300"
                              }`}
                            >
                              {primaryPerm}
                            </span>
                          )}
                        </div>
                        <div className="text-[0.6875rem] font-mono text-zinc-500 truncate mt-0.5 leading-tight">
                          {tool.category} · {tool.allowed_roles.length}{" "}
                          {tool.allowed_roles.length === 1 ? "role" : "roles"}
                          {tool.mcp_server ? ` · mcp:${tool.mcp_server}` : ""}
                        </div>
                      </div>
                    </div>
                    <div
                      className="flex items-center gap-1.5 shrink-0"
                      onClick={(e) => e.stopPropagation()}
                    >
                      {isBuiltin && (
                        <Switch
                          size="sm"
                          checked={isEnabled}
                          disabled={isTogglingThis}
                          label={`${isEnabled ? "Disable" : "Enable"} ${tool.name} tool`}
                          onChange={() =>
                            onToggleToolEnabled(tool.name, !isEnabled)
                          }
                        />
                      )}
                      {isMobile && (
                        <ChevronRight
                          className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                          aria-hidden="true"
                        />
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          ))}

        {/* MCP SERVERS LIST */}
        {tab === "mcp" &&
          (mcpServers.length === 0 ? (
            <div className="p-6 text-center space-y-2.5">
              <Plug
                className="h-6 w-6 mx-auto text-zinc-600"
                aria-hidden="true"
              />
              <p className="text-xs text-zinc-400">
                No MCP servers configured yet.
              </p>
            </div>
          ) : filteredMcpServers.length === 0 ? (
            <div className="p-6 text-center space-y-2">
              <p className="text-xs text-zinc-500">
                No MCP servers match your filter.
              </p>
              <button
                type="button"
                onClick={() => {
                  onSetSearchQuery("");
                  onSetMcpStatusFilter("all");
                }}
                className="text-xs font-medium text-violet-300 hover:text-violet-200"
              >
                Reset filters
              </button>
            </div>
          ) : (
            <div className="space-y-0.5">
              {filteredMcpServers.map((server) => {
                const { config, status } = server;
                const isSelected =
                  !isMobile && !isCreating && selectedMcpName === config.name;
                const isTogglingThis = busyKey === `toggle-mcp-${config.name}`;
                const dotTone: SemanticTone = !config.enabled
                  ? "neutral"
                  : status.connected
                    ? "emerald"
                    : "rose";
                return (
                  <div
                    key={config.name}
                    onClick={() => onSelectMcp(config.name)}
                    className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
                      isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                    } ${
                      isSelected
                        ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
                        : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
                    } ${!config.enabled ? "opacity-65" : ""}`}
                  >
                    <div className="flex items-center gap-2 min-w-0 flex-1">
                      <span className="inline-flex shrink-0">
                        <StatusDot
                          tone={dotTone}
                          className={!config.enabled ? "text-zinc-600" : ""}
                        />
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5 min-w-0">
                          <span className="font-mono text-xs font-medium text-zinc-100 truncate">
                            {config.name}
                          </span>
                          <MetaTag mono>{config.transport.type}</MetaTag>
                        </div>
                        <div className="text-[0.6875rem] font-mono text-zinc-500 truncate mt-0.5 leading-tight">
                          {!config.enabled
                            ? "Disabled"
                            : status.connected
                              ? `${status.tools_count} ${
                                  status.tools_count === 1 ? "tool" : "tools"
                                } ready`
                              : "Disconnected"}
                        </div>
                      </div>
                    </div>
                    <div
                      className="flex items-center gap-1.5 shrink-0"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <Switch
                        size="sm"
                        checked={config.enabled}
                        disabled={isTogglingThis}
                        label={`${config.enabled ? "Disable" : "Enable"} ${config.name} MCP server`}
                        onChange={() =>
                          onToggleMcpEnabled(server, !config.enabled)
                        }
                      />
                      {isMobile && (
                        <ChevronRight
                          className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                          aria-hidden="true"
                        />
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          ))}
      </div>

      {/* Bottom Footer Actions + Telemetry (matches AutomateTreePanel) */}
      <div
        className={`${
          isMobile ? "px-3 pt-2.5 pb-3 safe-bottom" : "px-2.5 pt-2.5 pb-2.5"
        } border-t border-zinc-800/80 bg-zinc-950/60 space-y-2 shrink-0`}
      >
        {tab === "playbooks" && (
          <button
            type="button"
            onClick={() => onCreatePlaybook()}
            className={`w-full inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border text-xs transition ${
              isCreating
                ? "bg-violet-600 border-violet-500 text-white font-medium"
                : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
            }`}
            title="New SKILL.md playbook"
          >
            <Plus
              className={`h-3.5 w-3.5 ${isCreating ? "text-white" : "text-zinc-400"}`}
              aria-hidden="true"
            />
            New Playbook
          </button>
        )}

        {tab === "tools" && (
          <button
            type="button"
            onClick={onCreateCustomTool}
            className={`w-full inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border text-xs transition ${
              isCreating
                ? "bg-violet-600 border-violet-500 text-white font-medium"
                : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
            }`}
            title="New custom tool"
          >
            <Plus
              className={`h-3.5 w-3.5 ${isCreating ? "text-white" : "text-zinc-400"}`}
              aria-hidden="true"
            />
            New Custom Tool
          </button>
        )}

        {tab === "mcp" && (
          <button
            type="button"
            onClick={onCreateMcp}
            className={`w-full inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border text-xs transition ${
              isCreating
                ? "bg-violet-600 border-violet-500 text-white font-medium"
                : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
            }`}
            title="Connect MCP server"
          >
            <Plus
              className={`h-3.5 w-3.5 ${isCreating ? "text-white" : "text-zinc-400"}`}
              aria-hidden="true"
            />
            Connect MCP Server
          </button>
        )}

        <div className="flex items-center justify-between gap-2 px-1 text-[0.6875rem] font-mono tabular-nums text-zinc-500">
          <div className="min-w-0 truncate">
            {tab === "playbooks" ? (
              <>
                <span className="text-zinc-300">
                  {enabledSkillsCount}/{skills.length}
                </span>{" "}
                active
              </>
            ) : tab === "tools" ? (
              <>
                <span className="text-zinc-300">
                  {enabledToolsCount}/{tools.length}
                </span>{" "}
                active
              </>
            ) : (
              <>
                <span className="text-zinc-300">
                  {connectedMcpCount}/{mcpServers.length}
                </span>{" "}
                connected
              </>
            )}
          </div>
          <button
            type="button"
            onClick={onRefresh}
            disabled={loading}
            className="inline-flex items-center justify-center h-6 w-6 rounded-full text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/70 transition shrink-0 disabled:opacity-50"
            title="Refresh intelligence data"
            aria-label="Refresh intelligence data"
          >
            <RefreshCw
              className={`h-3 w-3 ${loading ? "animate-spin" : ""}`}
              aria-hidden="true"
            />
          </button>
        </div>
      </div>
    </div>
  );
}
