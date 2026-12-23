import { useMemo } from "react";
import {
  ChevronRight,
  Folder,
  Globe,
  Plus,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import type {
  PermissionRule,
  RegisteredWorkspace,
  TrustProfile,
} from "../../types";
import { StatusDot } from "../ui/Badge";

export type PermissionsRailFilter = "all" | "custom" | "inherited";

export interface PermissionsRailPanelProps {
  variant: "desktop" | "mobile";
  workspaces: RegisteredWorkspace[];
  selectedScopeId: string;
  isCreatingRule: boolean;
  loading: boolean;
  globalProfile: TrustProfile;
  globalRules: PermissionRule[];
  workspaceProfiles: Record<string, TrustProfile | null>;
  workspaceRulesMap: Record<string, PermissionRule[]>;
  railSearch: string;
  railFilter: PermissionsRailFilter;
  totalRulesCount: number;
  getProfileName: (profile: TrustProfile) => string;
  onSetRailSearch: (query: string) => void;
  onSetRailFilter: (filter: PermissionsRailFilter) => void;
  onSelectScope: (scopeId: string, openMobile: boolean) => void;
  onCreateRule: (scopeId: string) => void;
  onRefresh: () => void;
}

export function PermissionsRailPanel({
  variant,
  workspaces,
  selectedScopeId,
  isCreatingRule,
  loading,
  globalProfile,
  globalRules,
  workspaceProfiles,
  workspaceRulesMap,
  railSearch,
  railFilter,
  totalRulesCount,
  getProfileName,
  onSetRailSearch,
  onSetRailFilter,
  onSelectScope,
  onCreateRule,
  onRefresh,
}: PermissionsRailPanelProps) {
  const isMobile = variant === "mobile";
  const globalSelected = !isMobile && selectedScopeId === "global";

  const isWorkspaceCustom = (wsId: string) => {
    const hasProfile =
      workspaceProfiles[wsId] !== null && workspaceProfiles[wsId] !== undefined;
    const hasRules = (workspaceRulesMap[wsId]?.length ?? 0) > 0;
    return hasProfile || hasRules;
  };

  const customWorkspaceCount = useMemo(
    () =>
      workspaces.filter((w) => {
        const hasProfile =
          workspaceProfiles[w.id] !== null &&
          workspaceProfiles[w.id] !== undefined;
        const hasRules = (workspaceRulesMap[w.id]?.length ?? 0) > 0;
        return hasProfile || hasRules;
      }).length,
    [workspaces, workspaceProfiles, workspaceRulesMap],
  );

  const filteredWorkspaces = useMemo(() => {
    const q = railSearch.trim().toLowerCase();
    return workspaces.filter((ws) => {
      const hasProfile =
        workspaceProfiles[ws.id] !== null &&
        workspaceProfiles[ws.id] !== undefined;
      const hasRules = (workspaceRulesMap[ws.id]?.length ?? 0) > 0;
      const custom = hasProfile || hasRules;
      if (railFilter === "custom" && !custom) return false;
      if (railFilter === "inherited" && custom) return false;
      if (!q) return true;
      return (
        ws.name.toLowerCase().includes(q) ||
        ws.root_path.toLowerCase().includes(q)
      );
    });
  }, [workspaces, railSearch, railFilter, workspaceProfiles, workspaceRulesMap]);

  const filterChips: ReadonlyArray<{
    id: PermissionsRailFilter;
    label: string;
    count: number;
  }> = [
    { id: "all", label: "All", count: workspaces.length },
    { id: "custom", label: "Custom", count: customWorkspaceCount },
    {
      id: "inherited",
      label: "Inherited",
      count: Math.max(0, workspaces.length - customWorkspaceCount),
    },
  ];

  return (
    <div className="flex flex-col flex-1 min-h-0">
      {/* Top: Search + Filter Chips */}
      <div
        className={`${
          isMobile ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
        } space-y-2 shrink-0 border-b border-zinc-800/70`}
      >
        <div className="relative flex items-center">
          <label
            htmlFor={`permissions-filter-${variant}`}
            className="sr-only"
          >
            Filter workspaces
          </label>
          <Search
            className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
            aria-hidden="true"
          />
          <input
            id={`permissions-filter-${variant}`}
            type="text"
            value={railSearch}
            onChange={(e) => onSetRailSearch(e.target.value)}
            placeholder="Filter workspaces…"
            className={`w-full min-w-0 rounded-full border border-zinc-800 bg-zinc-950/80 pl-8 pr-7 ${
              isMobile ? "h-9" : "h-8"
            } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
          />
          {railSearch && (
            <button
              type="button"
              onClick={() => onSetRailSearch("")}
              aria-label="Clear filter"
              className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>

        {workspaces.length > 0 && (
          <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
            {filterChips.map((chip) => {
              const active = railFilter === chip.id;
              return (
                <button
                  key={chip.id}
                  type="button"
                  onClick={() => onSetRailFilter(chip.id)}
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

      {/* Scrollable Scope Groups */}
      <div
        className={`flex-1 overflow-y-auto min-h-0 ${
          isMobile ? "px-3 py-3 space-y-4" : "p-2.5 space-y-4"
        }`}
      >
        {/* GROUP 1: BASELINE */}
        <div className="space-y-1">
          <div className="px-2 pb-0.5 flex items-center justify-between gap-2">
            <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
              Baseline
            </span>
          </div>

          <button
            type="button"
            onClick={() => onSelectScope("global", isMobile)}
            className={`w-full text-left flex items-start justify-between gap-2 rounded-xl border transition ${
              isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
            } ${
              globalSelected
                ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                : "border-transparent hover:bg-zinc-900/80 text-zinc-200"
            }`}
          >
            <div className="flex items-start gap-2 min-w-0 flex-1">
              <Globe
                className={`h-3.5 w-3.5 mt-0.5 shrink-0 ${
                  globalSelected ? "text-violet-300" : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0 flex-1">
                <div
                  className={`text-xs truncate ${
                    globalSelected
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Global Defaults
                </div>
                <div className="text-[0.6875rem] font-mono text-zinc-500 truncate mt-0.5">
                  {getProfileName(globalProfile)} · {globalRules.length}{" "}
                  {globalRules.length === 1 ? "rule" : "rules"}
                </div>
              </div>
            </div>
            {isMobile && (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-600 mt-0.5 shrink-0"
                aria-hidden="true"
              />
            )}
          </button>
        </div>

        {/* GROUP 2: WORKSPACES */}
        <div className="space-y-1">
          <div className="px-2 pb-0.5 flex items-center justify-between gap-2">
            <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
              Workspaces ({workspaces.length})
            </span>
            {workspaces.length > 0 && (
              <span className="text-[0.625rem] font-mono text-zinc-500">
                {filteredWorkspaces.length} shown
              </span>
            )}
          </div>

          {workspaces.length === 0 ? (
            <div className="rounded-xl border border-dashed border-zinc-800/90 bg-zinc-950/40 p-4 text-center space-y-1">
              <div className="text-xs font-medium text-zinc-300">
                No workspaces yet
              </div>
              <p className="text-[0.6875rem] text-zinc-500">
                Add a folder in Orchestrate to configure per-workspace
                overrides.
              </p>
            </div>
          ) : filteredWorkspaces.length === 0 ? (
            <div className="rounded-xl border border-dashed border-zinc-800/90 bg-zinc-950/40 p-4 text-center space-y-2">
              <div className="text-xs font-medium text-zinc-300">
                No matching workspaces
              </div>
              {(railSearch.trim() || railFilter !== "all") && (
                <button
                  type="button"
                  onClick={() => {
                    onSetRailSearch("");
                    onSetRailFilter("all");
                  }}
                  className="text-xs font-medium text-violet-300 hover:text-violet-200 transition"
                >
                  Reset filters
                </button>
              )}
            </div>
          ) : (
            filteredWorkspaces.map((ws) => {
              const selected = !isMobile && selectedScopeId === ws.id;
              const localRules = workspaceRulesMap[ws.id] ?? [];
              const customProf = workspaceProfiles[ws.id] ?? null;
              const effProf = customProf ?? globalProfile;
              const hasCustomProfile = customProf !== null;
              const hasAnyCustom = isWorkspaceCustom(ws.id);

              return (
                <button
                  key={ws.id}
                  type="button"
                  onClick={() => onSelectScope(ws.id, isMobile)}
                  className={`w-full text-left flex items-start justify-between gap-2 rounded-xl border transition ${
                    isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                  } ${
                    selected
                      ? "bg-violet-500/15 border-violet-400/35 text-violet-100"
                      : "border-transparent hover:bg-zinc-900/80 text-zinc-200"
                  }`}
                >
                  <div className="flex items-start gap-2 min-w-0 flex-1">
                    <Folder
                      className={`h-3.5 w-3.5 mt-0.5 shrink-0 ${
                        selected ? "text-violet-300" : "text-zinc-400"
                      }`}
                      aria-hidden="true"
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center justify-between gap-1.5">
                        <span
                          className={`text-xs truncate ${
                            selected
                              ? "font-semibold text-violet-100"
                              : "font-medium text-zinc-200"
                          }`}
                        >
                          {ws.name}
                        </span>
                        <span className="inline-flex items-center gap-1.5 shrink-0">
                          <StatusDot
                            tone={hasAnyCustom ? "violet" : "neutral"}
                            className={!hasAnyCustom ? "text-zinc-600" : ""}
                          />
                          <span
                            className={`rounded-md px-1.5 py-0.5 text-[0.625rem] font-medium shrink-0 ${
                              hasCustomProfile
                                ? "bg-violet-500/20 text-violet-200 border border-violet-400/35"
                                : "bg-zinc-800 text-zinc-400"
                            }`}
                          >
                            {getProfileName(effProf)}
                          </span>
                        </span>
                      </div>
                      <div className="text-[0.6875rem] font-mono text-zinc-500 truncate mt-0.5">
                        {localRules.length > 0
                          ? `${localRules.length} local ${
                              localRules.length === 1 ? "rule" : "rules"
                            }`
                          : "Inheriting global"}
                      </div>
                    </div>
                  </div>
                  {isMobile && (
                    <ChevronRight
                      className="h-3.5 w-3.5 text-zinc-600 mt-0.5 shrink-0"
                      aria-hidden="true"
                    />
                  )}
                </button>
              );
            })
          )}
        </div>
      </div>

      {/* Pinned Bottom Footer: New Rule + Status + Refresh (matches Automate / Mesh) */}
      <div
        className={`${
          isMobile ? "px-3 pt-2.5 pb-3 safe-bottom" : "px-2.5 pt-2.5 pb-2.5"
        } border-t border-zinc-800/80 bg-zinc-950/60 space-y-2 shrink-0`}
      >
        <button
          type="button"
          onClick={() => onCreateRule(selectedScopeId)}
          className={`w-full inline-flex items-center justify-center gap-1.5 ${
            isMobile ? "px-2.5 py-2 rounded-xl" : "px-2 py-1.5 rounded-lg"
          } border text-xs transition ${
            isCreatingRule
              ? "bg-violet-600 border-violet-500 text-white font-medium"
              : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
          }`}
          title="Add a permission rule to the selected scope"
        >
          <Plus
            className={`h-3.5 w-3.5 ${isCreatingRule ? "text-white" : "text-zinc-400"}`}
            aria-hidden="true"
          />
          New Rule
        </button>

        <div className="flex items-center justify-between gap-2 px-1 text-[0.6875rem] font-mono tabular-nums text-zinc-500">
          <div className="min-w-0 truncate">
            <span className="text-zinc-300">{totalRulesCount}</span>{" "}
            {totalRulesCount === 1 ? "rule" : "rules"} · Hard safety on
          </div>
          <button
            type="button"
            onClick={onRefresh}
            disabled={loading}
            className="inline-flex items-center justify-center h-6 w-6 rounded-md text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/70 transition shrink-0 disabled:opacity-50"
            title="Refresh permission rules"
            aria-label="Refresh permission rules"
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
