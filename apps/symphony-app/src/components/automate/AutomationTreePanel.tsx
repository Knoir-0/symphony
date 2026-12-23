import { useMemo, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  FolderGit2,
  Layers,
  Plus,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import type {
  Automation,
  AutomationRunStatus,
  RegisteredWorkspace,
} from "../../types";
import { StatusDot, type SemanticTone } from "../ui/Badge";

export type AutomateFilter = "all" | "active" | "paused" | "running";

function automationNextRunMs(auto: Automation): number {
  if (!auto.enabled || !auto.next_run_at) return Number.POSITIVE_INFINITY;
  const ts = Date.parse(auto.next_run_at);
  return Number.isNaN(ts) ? Number.POSITIVE_INFINITY : ts;
}

function automationStatusRank(auto: Automation): number {
  if (auto.is_running) return 0;
  if (auto.enabled) return 1;
  return 2;
}

function compareAutomations(a: Automation, b: Automation): number {
  const nextA = automationNextRunMs(a);
  const nextB = automationNextRunMs(b);
  if (nextA !== nextB) {
    return nextA < nextB ? -1 : 1;
  }

  const statusDiff = automationStatusRank(a) - automationStatusRank(b);
  if (statusDiff !== 0) return statusDiff;

  return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
}

export interface AutomationTreePanelProps {
  variant: "desktop" | "mobile";
  automations: Automation[];
  workspaces: RegisteredWorkspace[];
  selectedId: string | null;
  filter: AutomateFilter;
  searchQuery: string;
  nowMs: number;
  loading: boolean;
  busyKey: string | null;
  activeCount: number;
  runningCount: number;
  nextUpcoming: { auto: Automation; ts: number } | null;
  describeSchedule: (schedule: Automation["schedule"]) => string;
  formatCountdown: (iso: string | null, nowMs: number) => string;
  runStatusTone: (status: AutomationRunStatus) => SemanticTone;
  onSetFilter: (filter: AutomateFilter) => void;
  onSetSearchQuery: (query: string) => void;
  onSelectAutomation: (automation: Automation) => void;
  onToggleAutomation: (automation: Automation) => void;
  onCreateAutomation: (workspaceId?: string | null) => void;
  onRefresh: () => void;
}

export function AutomationTreePanel({
  variant,
  automations,
  workspaces,
  selectedId,
  filter,
  searchQuery,
  nowMs,
  loading,
  busyKey,
  activeCount,
  runningCount,
  nextUpcoming,
  describeSchedule,
  formatCountdown,
  runStatusTone,
  onSetFilter,
  onSetSearchQuery,
  onSelectAutomation,
  onToggleAutomation,
  onCreateAutomation,
  onRefresh,
}: AutomationTreePanelProps) {
  const isMobile = variant === "mobile";
  const [collapsedGroups, setCollapsedGroups] = useState<
    Record<string, boolean>
  >({});

  const normalizedQuery = searchQuery.trim().toLowerCase();

  const workspaceMap = useMemo(() => {
    const map = new Map<string, RegisteredWorkspace>();
    for (const w of workspaces) map.set(w.id, w);
    return map;
  }, [workspaces]);

  const sortedAutomations = useMemo(() => {
    return [...automations].sort(compareAutomations);
  }, [automations]);

  const filteredAutomations = useMemo(() => {
    return sortedAutomations.filter((a) => {
      if (filter === "active" && !a.enabled) return false;
      if (filter === "paused" && a.enabled) return false;
      if (filter === "running" && !a.is_running) return false;
      if (!normalizedQuery) return true;
      const wsName = a.workspace_id
        ? (workspaceMap.get(a.workspace_id)?.name ?? "")
        : "";
      return (
        a.name.toLowerCase().includes(normalizedQuery) ||
        a.prompt.toLowerCase().includes(normalizedQuery) ||
        wsName.toLowerCase().includes(normalizedQuery)
      );
    });
  }, [sortedAutomations, filter, normalizedQuery, workspaceMap]);

  const runningPinned = useMemo(() => {
    if (normalizedQuery || filter !== "all") return [];
    return sortedAutomations.filter((a) => a.is_running);
  }, [sortedAutomations, filter, normalizedQuery]);

  const { workspaceGroups, generalItems } = useMemo(() => {
    const byWs = new Map<string, Automation[]>();
    const general: Automation[] = [];
    for (const a of filteredAutomations) {
      if (a.workspace_id && workspaceMap.has(a.workspace_id)) {
        const list = byWs.get(a.workspace_id);
        if (list) list.push(a);
        else byWs.set(a.workspace_id, [a]);
      } else {
        general.push(a);
      }
    }
    const groups: Array<{
      workspace: RegisteredWorkspace;
      items: Automation[];
    }> = [];
    for (const ws of workspaces) {
      const items = byWs.get(ws.id);
      if (items && items.length > 0) {
        groups.push({ workspace: ws, items });
      }
    }
    return { workspaceGroups: groups, generalItems: general };
  }, [filteredAutomations, workspaceMap, workspaces]);

  const toggleGroup = (key: string) => {
    setCollapsedGroups((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const renderRow = (auto: Automation, options?: { showWorkspace?: boolean }) => {
    const isSelected = !isMobile && auto.id === selectedId;
    const ws = auto.workspace_id ? workspaceMap.get(auto.workspace_id) : null;
    const dotTone: SemanticTone = auto.is_running
      ? "violet"
      : !auto.enabled
        ? "neutral"
        : auto.last_run_status
          ? runStatusTone(auto.last_run_status)
          : "emerald";

    return (
      <div
        key={auto.id}
        onClick={() => onSelectAutomation(auto)}
        className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
          isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
        } ${
          isSelected
            ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
            : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
        }`}
      >
        <div className="flex items-start gap-2 min-w-0 flex-1">
          <span className="pt-1.5 inline-flex shrink-0">
            <StatusDot
              tone={dotTone}
              pulse={auto.is_running}
              className={!auto.is_running && !auto.enabled ? "text-zinc-600" : ""}
            />
          </span>
          <div className="min-w-0 flex-1">
            <div className="text-xs font-medium text-zinc-100 truncate leading-snug">
              {auto.name}
            </div>
            <div className="text-[0.6875rem] font-mono tabular-nums text-zinc-500 truncate mt-0.5 leading-tight">
              {options?.showWorkspace && ws ? `${ws.name} · ` : ""}
              {auto.is_running ? (
                <span className="text-violet-300">Running now…</span>
              ) : auto.enabled ? (
                <>
                  {describeSchedule(auto.schedule)} ·{" "}
                  {formatCountdown(auto.next_run_at, nowMs)}
                </>
              ) : (
                <>{describeSchedule(auto.schedule)} · Paused</>
              )}
            </div>
          </div>
        </div>

        <div
          className="flex items-center gap-1.5 shrink-0"
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="switch"
            aria-checked={auto.enabled}
            aria-label={
              auto.enabled ? `Pause ${auto.name}` : `Enable ${auto.name}`
            }
            disabled={busyKey === `toggle:${auto.id}`}
            onClick={() => onToggleAutomation(auto)}
            className={`relative inline-flex h-4.5 w-8 items-center rounded-full border transition ${
              auto.enabled
                ? "bg-violet-500 border-violet-400"
                : "bg-zinc-800 border-zinc-700"
            } disabled:opacity-50`}
          >
            <span
              className={`inline-block h-3 w-3 rounded-full bg-white transition-transform ${
                auto.enabled ? "translate-x-4" : "translate-x-0.5"
              }`}
            />
          </button>
          {isMobile && (
            <ChevronRight
              className="h-3.5 w-3.5 text-zinc-600 shrink-0"
              aria-hidden="true"
            />
          )}
        </div>
      </div>
    );
  };

  const filterChips: ReadonlyArray<{
    id: AutomateFilter;
    label: string;
    count: number;
  }> = [
    { id: "all", label: "All", count: automations.length },
    { id: "active", label: "Armed", count: activeCount },
    {
      id: "paused",
      label: "Paused",
      count: automations.length - activeCount,
    },
    { id: "running", label: "Running", count: runningCount },
  ];

  return (
    <div className="flex flex-col flex-1 min-h-0">
      {/* Search + New + Filter Chips */}
      <div
        className={`${
          isMobile ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
        } space-y-2 shrink-0 border-b border-zinc-800/70`}
      >
        <div className="flex items-center gap-1.5">
          <div className="relative flex-1 min-w-0 flex items-center">
            <label htmlFor={`automations-filter-${variant}`} className="sr-only">
              Filter automations
            </label>
            <Search
              className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
              aria-hidden="true"
            />
            <input
              id={`automations-filter-${variant}`}
              type="text"
              value={searchQuery}
              onChange={(e) => onSetSearchQuery(e.target.value)}
              placeholder="Filter automations…"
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

          {!isMobile && (
            <button
              type="button"
              onClick={() => onCreateAutomation(null)}
              className="inline-flex items-center gap-1 h-8 px-3 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
              title="New automation"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              <span>New</span>
            </button>
          )}
        </div>

        <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
          {filterChips.map((chip) => {
            const active = filter === chip.id;
            return (
              <button
                key={chip.id}
                type="button"
                onClick={() => onSetFilter(chip.id)}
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
      </div>

      {/* Scrollable Project-Grouped Automation Tree */}
      <div
        className={`flex-1 overflow-y-auto min-h-0 ${
          isMobile ? "px-3 py-3 space-y-3" : "px-2.5 py-2 space-y-3"
        }`}
      >
        {runningPinned.length > 0 && (
          <>
            <div className="space-y-1">
              <div className="px-2 flex items-center justify-between text-[0.6875rem] uppercase tracking-wider font-semibold text-zinc-500">
                <span>Running Now</span>
                <span className="font-mono text-[0.625rem]">
                  {runningPinned.length}
                </span>
              </div>
              <div className="space-y-0.5">
                {runningPinned.map((auto) =>
                  renderRow(auto, { showWorkspace: true }),
                )}
              </div>
            </div>
            <div className="border-t border-zinc-800/70" />
          </>
        )}

        {workspaceGroups.length === 0 && generalItems.length === 0 ? (
          <div className="p-6 text-center text-xs text-zinc-500">
            No automations match your filter.
          </div>
        ) : (
          <>
            {workspaceGroups.map(({ workspace, items }) => {
              const isCollapsed = Boolean(collapsedGroups[workspace.id]);
              return (
                <div key={workspace.id} className="space-y-0.5">
                  <div className="group flex items-center justify-between gap-1 px-1.5 py-1 rounded-lg hover:bg-zinc-800/40 transition">
                    <button
                      type="button"
                      onClick={() => toggleGroup(workspace.id)}
                      className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                      aria-expanded={!isCollapsed}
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
                      <FolderGit2
                        className="h-3.5 w-3.5 text-violet-400 shrink-0"
                        aria-hidden="true"
                      />
                      <span className="text-xs font-semibold text-zinc-200 truncate">
                        {workspace.name}
                      </span>
                      <span className="text-[0.6875rem] font-mono text-zinc-500 shrink-0">
                        {items.length}
                      </span>
                    </button>
                    <button
                      type="button"
                      onClick={() => onCreateAutomation(workspace.id)}
                      title={`New automation in ${workspace.name}`}
                      aria-label={`New automation in ${workspace.name}`}
                      className={`${
                        isMobile
                          ? "opacity-100"
                          : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
                      } p-1 rounded-md text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition shrink-0`}
                    >
                      <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                  {!isCollapsed && (
                    <div className="pl-2 space-y-0.5">
                      {items.map((auto) => renderRow(auto))}
                    </div>
                  )}
                </div>
              );
            })}

            {generalItems.length > 0 && (
              <div className="space-y-0.5">
                <div className="group flex items-center justify-between gap-1 px-1.5 py-1 rounded-lg hover:bg-zinc-800/40 transition">
                  <button
                    type="button"
                    onClick={() => toggleGroup("__general__")}
                    className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                    aria-expanded={!collapsedGroups["__general__"]}
                  >
                    {collapsedGroups["__general__"] ? (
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
                    <Layers
                      className="h-3.5 w-3.5 text-zinc-400 shrink-0"
                      aria-hidden="true"
                    />
                    <span className="text-xs font-semibold text-zinc-300 truncate">
                      General
                    </span>
                    <span className="text-[0.6875rem] font-mono text-zinc-500 shrink-0">
                      {generalItems.length}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onCreateAutomation("")}
                    title="New general automation"
                    aria-label="New general automation"
                    className={`${
                      isMobile
                        ? "opacity-100"
                        : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
                    } p-1 rounded-md text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 transition shrink-0`}
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </div>
                {!collapsedGroups["__general__"] && (
                  <div className="pl-2 space-y-0.5">
                    {generalItems.map((auto) => renderRow(auto))}
                  </div>
                )}
              </div>
            )}
          </>
        )}
      </div>

      {/* Compact Scheduler Pulse Footer */}
      <div className="px-3 py-2 border-t border-zinc-800/80 bg-zinc-950/60 flex items-center justify-between gap-2 shrink-0 safe-bottom md:pb-2">
        <div className="min-w-0 truncate text-[0.6875rem] font-mono tabular-nums text-zinc-400">
          <span className="text-zinc-200">
            {activeCount}/{automations.length}
          </span>{" "}
          armed
          {nextUpcoming && (
            <>
              {" "}
              · Next{" "}
              <span className="text-violet-300">
                {formatCountdown(nextUpcoming.auto.next_run_at, nowMs)}
              </span>
            </>
          )}
        </div>
        <button
          type="button"
          onClick={onRefresh}
          className="inline-flex items-center justify-center h-6 w-6 rounded-md text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/70 transition shrink-0"
          title="Refresh automations"
          aria-label="Refresh automations"
        >
          <RefreshCw
            className={`h-3 w-3 ${loading ? "animate-spin" : ""}`}
            aria-hidden="true"
          />
        </button>
      </div>
    </div>
  );
}
