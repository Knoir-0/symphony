import { useMemo, useState, type FormEvent } from "react";
import {
  Brain,
  ChevronDown,
  ChevronRight,
  FolderGit2,
  FolderOpen,
  Loader2,
  MessageSquare,
  Plus,
  QrCode,
  RefreshCw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import type {
  ChatSession,
  FleetOverviewSnapshot,
  FoundationStatus,
  RegisteredWorkspace,
} from "../../types";
import type { ProjectAddMode } from "../OrchestrateView";
import { StatusDot } from "../ui/Badge";
import { AddProjectForms } from "./AddProjectForms";
import { formatRelativeTime, sessionStatusIndicator } from "./formatters";

const DEFAULT_VISIBLE_THREADS_PER_GROUP = 5;

export interface ProjectTreePanelProps {
  variant: "desktop" | "mobile";
  status: FoundationStatus;
  fleet: FleetOverviewSnapshot;
  canCreateProjects: boolean;
  isTauri: boolean;
  isProjectBusy: boolean;
  isMeshBusy: boolean;

  projects: RegisteredWorkspace[];
  expandedProjectIds: Record<string, boolean>;
  projectSessionsMap: Map<string, ChatSession[]>;
  unassignedSessions: ChatSession[];
  sessions: ChatSession[];
  activeGoalId: string | null;
  activeMemoryProjectId: string | null;
  memoryCountByProject?: Record<string, number>;

  projectAddMode: ProjectAddMode;
  manualFolderPath: string;

  generatingGoalIds: Record<string, boolean>;
  pendingQuestionGoalIds: Record<string, boolean>;
  unreadGoalIds: Record<string, boolean>;
  chatErrorByGoal: Record<string, string>;

  onSetProjectAddMode: (mode: ProjectAddMode) => void;
  onSetManualFolderPath: (v: string) => void;
  onSelectProjectFolder: () => void;
  onAddManualFolder: (e: FormEvent) => void;
  onRemoveProject: (project: RegisteredWorkspace) => void;
  onToggleProjectExpanded: (projectId: string) => void;
  onOpenProjectMemory: (projectId: string) => void;
  onSelectSession: (session: ChatSession) => void;
  onCreateSession: (projectId?: string | null) => void;
  onDeleteSession: (goalId: string) => void;
  onClearAllUnread: () => void;
  onSyncFleet: () => void;
  onOpenNetworkSection: () => void;
}

export function ProjectTreePanel(props: ProjectTreePanelProps) {
  const {
    variant,
    status,
    fleet,
    canCreateProjects,
    isProjectBusy,
    isMeshBusy,
    projects,
    expandedProjectIds,
    projectSessionsMap,
    unassignedSessions,
    sessions,
    activeGoalId,
    activeMemoryProjectId,
    memoryCountByProject,
    projectAddMode,
    manualFolderPath,
    generatingGoalIds,
    pendingQuestionGoalIds,
    unreadGoalIds,
    chatErrorByGoal,
    onSetProjectAddMode,
    onSetManualFolderPath,
    onSelectProjectFolder,
    onAddManualFolder,
    onRemoveProject,
    onToggleProjectExpanded,
    onOpenProjectMemory,
    onSelectSession,
    onCreateSession,
    onDeleteSession,
    onClearAllUnread,
    onSyncFleet,
    onOpenNetworkSection,
  } = props;

  const isMobile = variant === "mobile";
  const [searchQuery, setSearchQuery] = useState("");
  const [confirmDeleteSessionId, setConfirmDeleteSessionId] = useState<
    string | null
  >(null);
  const [confirmRemoveProjectId, setConfirmRemoveProjectId] = useState<
    string | null
  >(null);
  const [expandedThreadListIds, setExpandedThreadListIds] = useState<
    Record<string, boolean>
  >({});

  const normalizedQuery = searchQuery.trim().toLowerCase();

  const projectNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of projects) {
      map.set(p.id, p.name);
    }
    return map;
  }, [projects]);

  const activeSessions = useMemo(() => {
    if (normalizedQuery) return [];
    const priority = (s: ChatSession) => {
      if (chatErrorByGoal[s.id]) return 0;
      if (pendingQuestionGoalIds[s.id]) return 1;
      if (generatingGoalIds[s.id]) return 2;
      return 3;
    };
    return sessions
      .filter(
        (s) =>
          Boolean(generatingGoalIds[s.id]) ||
          Boolean(pendingQuestionGoalIds[s.id]) ||
          Boolean(chatErrorByGoal[s.id]),
      )
      .sort((a, b) => priority(a) - priority(b));
  }, [
    normalizedQuery,
    sessions,
    generatingGoalIds,
    pendingQuestionGoalIds,
    chatErrorByGoal,
  ]);

  const unreadSessions = useMemo(() => {
    if (normalizedQuery) return [];
    const activeIds = new Set(activeSessions.map((s) => s.id));
    return sessions.filter(
      (s) => Boolean(unreadGoalIds[s.id]) && !activeIds.has(s.id),
    );
  }, [normalizedQuery, sessions, unreadGoalIds, activeSessions]);

  const filteredUnassigned = useMemo(() => {
    if (!normalizedQuery) return unassignedSessions;
    return unassignedSessions.filter((s) =>
      s.title.toLowerCase().includes(normalizedQuery),
    );
  }, [unassignedSessions, normalizedQuery]);

  const hasAnyMatches = useMemo(() => {
    if (!normalizedQuery) return true;
    if (filteredUnassigned.length > 0) return true;
    return projects.some((proj) => {
      if (proj.name.toLowerCase().includes(normalizedQuery)) return true;
      const list = projectSessionsMap.get(proj.id) ?? [];
      return list.some((s) => s.title.toLowerCase().includes(normalizedQuery));
    });
  }, [normalizedQuery, filteredUnassigned.length, projects, projectSessionsMap]);

  const renderSessionRow = (
    sess: ChatSession,
    options?: { showProjectName?: boolean },
  ) => {
    const isActive = !activeMemoryProjectId && activeGoalId === sess.id;
    const statusIndicator = sessionStatusIndicator({
      status: sess.status,
      isGenerating: Boolean(generatingGoalIds[sess.id]),
      hasPendingQuestions: Boolean(pendingQuestionGoalIds[sess.id]),
      hasError: Boolean(chatErrorByGoal[sess.id]),
      isUnread: Boolean(unreadGoalIds[sess.id]),
      hasWorktree: Boolean(sess.worktree_path),
    });
    const relTime = formatRelativeTime(sess.updated_at || sess.created_at);
    const projName =
      options?.showProjectName && sess.workspace_id
        ? projectNameById.get(sess.workspace_id)
        : null;

    return (
      <div
        key={sess.id}
        onClick={() => onSelectSession(sess)}
        className={`group flex items-center justify-between gap-1.5 rounded-xl cursor-pointer transition ${
          isMobile ? "px-3 py-2.5 text-xs" : "px-2 py-1.5 text-xs"
        } ${
          isActive
            ? "bg-violet-500/15 text-violet-100 border border-violet-500/30 font-medium"
            : "text-zinc-300 hover:bg-zinc-800/50 border border-transparent"
        }`}
      >
        <div className="flex items-center gap-2 min-w-0 flex-1">
          {statusIndicator ? (
            <span
              className="w-3.5 inline-flex items-center justify-center shrink-0"
              title={statusIndicator.label}
              aria-label={statusIndicator.label}
            >
              <StatusDot
                tone={statusIndicator.tone}
                pulse={statusIndicator.pulse}
              />
            </span>
          ) : (
            <span className="w-3.5 inline-flex items-center justify-center shrink-0">
              <MessageSquare
                className="h-3 w-3 opacity-50"
                aria-hidden="true"
              />
            </span>
          )}
          <div className="min-w-0 flex-1">
            <div className="truncate leading-snug">{sess.title}</div>
            {projName && (
              <div className="text-[0.625rem] text-zinc-500 truncate">
                {projName}
              </div>
            )}
          </div>
        </div>

        {confirmDeleteSessionId === sess.id ? (
          <div
            className="inline-flex items-center gap-1 shrink-0"
            onClick={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              onClick={() => {
                setConfirmDeleteSessionId(null);
                onDeleteSession(sess.id);
              }}
              className="px-2.5 py-1 rounded-full bg-rose-600 hover:bg-rose-500 text-white text-[0.625rem] font-medium transition"
            >
              Delete
            </button>
            <button
              type="button"
              onClick={() => setConfirmDeleteSessionId(null)}
              className="px-2 py-1 rounded-full text-zinc-400 hover:text-zinc-200 text-[0.625rem] transition"
            >
              Cancel
            </button>
          </div>
        ) : (
          <div
            className={`relative flex items-center gap-1 shrink-0 ${
              isMobile ? "min-h-8" : "h-6"
            }`}
          >
            {relTime && (
              <span
                className={`text-[0.625rem] font-mono text-zinc-500 transition-opacity ${
                  isMobile
                    ? ""
                    : "group-hover:opacity-0 group-focus-within:opacity-0"
                }`}
              >
                {relTime}
              </span>
            )}
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                setConfirmDeleteSessionId(sess.id);
              }}
              className={`${
                isMobile
                  ? "touch-target h-8 w-8 inline-flex items-center justify-center text-zinc-500"
                  : "absolute right-0 top-1/2 -translate-y-1/2 h-6 w-6 inline-flex items-center justify-center text-zinc-500 opacity-0 pointer-events-none group-hover:opacity-100 group-hover:pointer-events-auto focus-visible:opacity-100 focus-visible:pointer-events-auto"
              } hover:text-rose-400 hover:bg-zinc-800/80 transition rounded-full shrink-0`}
              aria-label={`Delete chat ${sess.title}`}
              title="Delete chat"
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
            {isMobile && (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                aria-hidden="true"
              />
            )}
          </div>
        )}
      </div>
    );
  };

  const renderTruncatedSessionList = (
    groupKey: string,
    list: ChatSession[],
    options?: { showProjectName?: boolean },
  ) => {
    const isShowingAll =
      Boolean(normalizedQuery) ||
      Boolean(expandedThreadListIds[groupKey]) ||
      list.length <= DEFAULT_VISIBLE_THREADS_PER_GROUP;
    const displayed = isShowingAll
      ? list
      : list.slice(0, DEFAULT_VISIBLE_THREADS_PER_GROUP);
    const remaining = list.length - displayed.length;

    return (
      <>
        {displayed.map((sess) => renderSessionRow(sess, options))}
        {!normalizedQuery &&
          list.length > DEFAULT_VISIBLE_THREADS_PER_GROUP && (
            <button
              type="button"
              onClick={() =>
                setExpandedThreadListIds((prev) => ({
                  ...prev,
                  [groupKey]: !prev[groupKey],
                }))
              }
              className={`w-full text-left flex items-center justify-between gap-2 rounded-lg text-[0.6875rem] font-medium text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/50 transition ${
                isMobile ? "px-3 py-2" : "px-2 py-1.5"
              }`}
            >
              <span>
                {remaining > 0 ? `Show ${remaining} more` : "Show less"}
              </span>
            </button>
          )}
      </>
    );
  };

  return (
    <div className="flex flex-col flex-1 min-h-0">
      {/* Top Filter Input + Inline Project Add Forms */}
      <div
        className={`${
          isMobile ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
        } space-y-2 shrink-0 ${
          projects.length > 0 ||
          unassignedSessions.length > 0 ||
          projectAddMode !== "none"
            ? "border-b border-zinc-800/70"
            : ""
        }`}
      >
        {(projects.length > 0 || unassignedSessions.length > 0) && (
          <div className="relative flex items-center">
            <Search
              className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
              aria-hidden="true"
            />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Filter projects & threads…"
              aria-label="Filter projects and threads"
              className={`w-full min-w-0 rounded-full border border-zinc-800 bg-zinc-950/80 pl-8 pr-7 ${
                isMobile ? "h-9" : "h-8"
              } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
            />
            {searchQuery && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label="Clear filter"
                className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>
        )}

        <AddProjectForms
          canCreateProjects={canCreateProjects}
          projectAddMode={projectAddMode}
          manualFolderPath={manualFolderPath}
          isProjectBusy={isProjectBusy}
          onSetProjectAddMode={onSetProjectAddMode}
          onSetManualFolderPath={onSetManualFolderPath}
          onAddManualFolder={onAddManualFolder}
        />
      </div>

      {/* Scrollable Live Project Tree */}
      <div
        className={`flex-1 overflow-y-auto min-h-0 ${
          isMobile ? "px-3 py-3 space-y-4" : "px-2.5 py-2 space-y-3"
        }`}
      >
        {projects.length === 0 && unassignedSessions.length === 0 ? (
          <div className="rounded-xl border border-dashed border-zinc-800 bg-zinc-950/40 p-4 text-center space-y-3">
            <div className="mx-auto h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-400/25 flex items-center justify-center text-violet-300">
              <FolderGit2 className="h-4 w-4" aria-hidden="true" />
            </div>
            {canCreateProjects ? (
              <>
                <div className="space-y-1">
                  <div className="text-xs font-medium text-zinc-200">
                    No projects yet
                  </div>
                  <p className="text-xs text-zinc-400 leading-relaxed">
                    Select a folder or clone a Git repo to organize chats across
                    your mesh.
                  </p>
                </div>
                <div className="space-y-1.5 pt-1">
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={onSelectProjectFolder}
                    className="w-full inline-flex items-center justify-center gap-2 min-h-10 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    {isProjectBusy ? (
                      <Loader2
                        className="h-3.5 w-3.5 animate-spin"
                        aria-hidden="true"
                      />
                    ) : (
                      <FolderOpen
                        className="h-3.5 w-3.5"
                        aria-hidden="true"
                      />
                    )}
                    Select Folder
                  </button>
                </div>
              </>
            ) : (
              <>
                <div className="space-y-1">
                  <div className="text-xs font-medium text-zinc-200">
                    No projects yet
                  </div>
                  <p className="text-xs text-zinc-400 leading-relaxed">
                    Select a folder on this device (Chat &amp; Plan) or pair a
                    desktop.
                  </p>
                </div>
                <div className="space-y-1.5 pt-1">
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={onSelectProjectFolder}
                    className="w-full inline-flex items-center justify-center gap-2 min-h-10 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    {isProjectBusy ? (
                      <Loader2
                        className="h-3.5 w-3.5 animate-spin"
                        aria-hidden="true"
                      />
                    ) : (
                      <FolderOpen
                        className="h-3.5 w-3.5"
                        aria-hidden="true"
                      />
                    )}
                    Select Folder
                  </button>
                  <button
                    type="button"
                    disabled={isMeshBusy}
                    onClick={() =>
                      fleet.paired_peers.length > 0
                        ? onSyncFleet()
                        : onOpenNetworkSection()
                    }
                    className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
                  >
                    {fleet.paired_peers.length > 0 ? (
                      <>
                        <RefreshCw
                          className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
                          aria-hidden="true"
                        />
                        Sync Network
                      </>
                    ) : (
                      <>
                        <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                        Connect in Network
                      </>
                    )}
                  </button>
                </div>
              </>
            )}
          </div>
        ) : !hasAnyMatches ? (
          <div className="px-2 py-8 text-center space-y-2">
            <div className="text-xs text-zinc-400">
              No projects or threads match &ldquo;{searchQuery.trim()}&rdquo;
            </div>
            <button
              type="button"
              onClick={() => setSearchQuery("")}
              className="px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900 text-xs text-zinc-300 hover:text-zinc-100 transition"
            >
              Clear filter
            </button>
          </div>
        ) : (
          <>
            {/* Pinned Active Section */}
            {activeSessions.length > 0 && (
              <div className="space-y-1">
                <div className="px-2 flex items-center justify-between text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                  <span>Active</span>
                  <span className="font-mono text-[0.625rem]">
                    {activeSessions.length}
                  </span>
                </div>
                <div
                  className={
                    isMobile
                      ? "rounded-2xl border border-zinc-800/90 bg-zinc-900/50 p-1 space-y-0.5"
                      : "space-y-0.5"
                  }
                >
                  {renderTruncatedSessionList("__active__", activeSessions, {
                    showProjectName: true,
                  })}
                </div>
              </div>
            )}

            {/* Pinned Unread Section */}
            {unreadSessions.length > 0 && (
              <div className="space-y-1">
                <div className="px-2 flex items-center justify-between gap-2 text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span>Unread</span>
                    <span className="font-mono text-[0.625rem]">
                      {unreadSessions.length}
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={onClearAllUnread}
                    aria-label="Clear all unread chats"
                    className="touch-target normal-case tracking-normal font-medium text-[0.6875rem] text-zinc-400 hover:text-zinc-200 px-1.5 py-0.5 rounded-full hover:bg-zinc-800/70 transition shrink-0"
                  >
                    Clear
                  </button>
                </div>
                <div
                  className={
                    isMobile
                      ? "rounded-2xl border border-zinc-800/90 bg-zinc-900/50 p-1 space-y-0.5"
                      : "space-y-0.5"
                  }
                >
                  {renderTruncatedSessionList("__unread__", unreadSessions, {
                    showProjectName: true,
                  })}
                </div>
              </div>
            )}

            {/* Collapsible Projects Tree */}
            {projects.length > 0 && (
              <div className="space-y-1.5">
                <div className="px-2 flex items-center justify-between text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                  <span>Projects</span>
                  <span className="font-mono text-[0.625rem]">
                    {projects.length}
                  </span>
                </div>

                <div className={isMobile ? "space-y-2" : "space-y-1"}>
                  {projects.map((proj) => {
                    const allProjThreads =
                      projectSessionsMap.get(proj.id) ?? [];
                    const nameMatches =
                      !normalizedQuery ||
                      proj.name.toLowerCase().includes(normalizedQuery);
                    const matchingThreads = normalizedQuery
                      ? nameMatches
                        ? allProjThreads
                        : allProjThreads.filter((s) =>
                            s.title.toLowerCase().includes(normalizedQuery),
                          )
                      : allProjThreads;

                    if (
                      normalizedQuery &&
                      !nameMatches &&
                      matchingThreads.length === 0
                    ) {
                      return null;
                    }

                    const isExpanded = normalizedQuery
                      ? true
                      : Boolean(expandedProjectIds[proj.id]);
                    const hasActiveChild = allProjThreads.some(
                      (s) =>
                        Boolean(generatingGoalIds[s.id]) ||
                        Boolean(pendingQuestionGoalIds[s.id]) ||
                        Boolean(chatErrorByGoal[s.id]) ||
                        Boolean(unreadGoalIds[s.id]),
                    );
                    const activeChildTone = allProjThreads.some((s) =>
                      Boolean(chatErrorByGoal[s.id]),
                    )
                      ? "rose"
                      : allProjThreads.some((s) =>
                            Boolean(pendingQuestionGoalIds[s.id]),
                          )
                        ? "amber"
                        : allProjThreads.some((s) =>
                              Boolean(generatingGoalIds[s.id]),
                            )
                          ? "violet"
                          : "emerald";

                    const isLocalOwner =
                      !proj.owner_node_id ||
                      proj.owner_node_id === status.node_id;
                    const isOrphanedRemote =
                      !isLocalOwner &&
                      Boolean(proj.owner_node_id) &&
                      !fleet.paired_peers.some(
                        (peer) => peer.node_id === proj.owner_node_id,
                      );
                    const canRemove = isLocalOwner || isOrphanedRemote;

                    return (
                      <div
                        key={proj.id}
                        className={
                          isMobile
                            ? "rounded-2xl border border-zinc-800/90 bg-zinc-900/45 overflow-hidden"
                            : "space-y-0.5"
                        }
                      >
                        <div
                          className={`group flex items-center justify-between gap-1 transition ${
                            isMobile
                              ? "px-3 py-2.5 hover:bg-zinc-900/80"
                              : "px-1.5 py-1.5 rounded-lg hover:bg-zinc-800/50"
                          }`}
                        >
                          <button
                            type="button"
                            onClick={() => onToggleProjectExpanded(proj.id)}
                            aria-expanded={isExpanded}
                            title={proj.root_path}
                            className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                          >
                            {isExpanded ? (
                              <ChevronDown
                                className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                                aria-hidden="true"
                              />
                            ) : (
                              <ChevronRight
                                className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                                aria-hidden="true"
                              />
                            )}
                            <FolderGit2
                              className="h-3.5 w-3.5 text-violet-400 shrink-0"
                              aria-hidden="true"
                            />
                            <div className="min-w-0 flex-1">
                              <div className="flex items-center gap-1.5 min-w-0">
                                <span className="text-xs font-semibold text-zinc-100 truncate">
                                  {proj.name}
                                </span>
                                {!isExpanded && hasActiveChild && (
                                  <StatusDot
                                    tone={activeChildTone}
                                    pulse={
                                      activeChildTone === "violet" ||
                                      activeChildTone === "amber"
                                    }
                                  />
                                )}
                              </div>
                              {!isLocalOwner && proj.owner_display_name && (
                                <div className="text-[0.625rem] text-zinc-500 truncate">
                                  on {proj.owner_display_name}
                                </div>
                              )}
                            </div>
                          </button>

                          {confirmRemoveProjectId === proj.id ? (
                            <div
                              className="inline-flex items-center gap-1 shrink-0"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <button
                                type="button"
                                onClick={() => {
                                  setConfirmRemoveProjectId(null);
                                  onRemoveProject(proj);
                                }}
                                className="px-2.5 py-1 rounded-full bg-rose-600 hover:bg-rose-500 text-white text-[0.625rem] font-medium transition"
                              >
                                Remove
                              </button>
                              <button
                                type="button"
                                onClick={() => setConfirmRemoveProjectId(null)}
                                className="px-2 py-1 rounded-full text-zinc-400 hover:text-zinc-200 text-[0.625rem] transition"
                              >
                                Cancel
                              </button>
                            </div>
                          ) : (
                            <div className="flex items-center gap-1 shrink-0">
                              <span className="font-mono text-[0.625rem] text-zinc-500 px-0.5">
                                {matchingThreads.length}
                              </span>
                              {canRemove && (
                                <button
                                  type="button"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    setConfirmRemoveProjectId(proj.id);
                                  }}
                                  className={`${
                                    isMobile
                                      ? "touch-target h-8 w-8 inline-flex items-center justify-center text-zinc-500"
                                      : "h-6 w-6 inline-flex items-center justify-center text-zinc-500 opacity-0 pointer-events-none group-hover:opacity-100 group-hover:pointer-events-auto focus-visible:opacity-100 focus-visible:pointer-events-auto"
                                  } hover:text-rose-400 hover:bg-zinc-800/80 transition rounded-full shrink-0`}
                                  aria-label={`Remove project ${proj.name}`}
                                  title={`Remove project ${proj.name}`}
                                >
                                  <Trash2
                                    className="h-3.5 w-3.5"
                                    aria-hidden="true"
                                  />
                                </button>
                              )}
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  onCreateSession(proj.id);
                                }}
                                aria-label={`New chat in ${proj.name}`}
                                title={`New chat in ${proj.name}`}
                                className={`${
                                  isMobile ? "touch-target h-8 w-8" : "h-6 w-6"
                                } rounded-full hover:bg-violet-500/20 text-zinc-400 hover:text-violet-300 flex items-center justify-center transition shrink-0`}
                              >
                                <Plus
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                              </button>
                            </div>
                          )}
                        </div>

                        {isExpanded && (
                          <div
                            className={
                              isMobile
                                ? "border-t border-zinc-800/70 px-1.5 py-1.5 space-y-0.5"
                                : "pl-3.5 pr-0.5 space-y-0.5"
                            }
                          >
                            {/* Pinned per-project Memory entry */}
                            <button
                              type="button"
                              onClick={() => onOpenProjectMemory(proj.id)}
                              aria-current={
                                activeMemoryProjectId === proj.id
                                  ? "page"
                                  : undefined
                              }
                              className={`w-full flex items-center justify-between gap-2 rounded-xl text-left transition ${
                                isMobile
                                  ? "px-3 py-2 text-xs"
                                  : "px-2 py-1.5 text-xs"
                              } ${
                                activeMemoryProjectId === proj.id
                                  ? "bg-violet-500/15 border border-violet-500/30 text-violet-100 font-medium"
                                  : "text-zinc-300 hover:bg-zinc-800/50 hover:text-zinc-100 border border-transparent"
                              }`}
                            >
                              <span className="inline-flex items-center gap-1.5 min-w-0">
                                <Brain
                                  className={`h-3.5 w-3.5 shrink-0 ${
                                    activeMemoryProjectId === proj.id
                                      ? "text-violet-300"
                                      : "text-violet-400"
                                  }`}
                                  aria-hidden="true"
                                />
                                <span className="truncate">
                                  {isMobile ? "Workspace Memory" : "Memory"}
                                </span>
                              </span>
                              {memoryCountByProject?.[proj.id] != null && (
                                <span
                                  className={`hex-badge inline-flex items-center font-mono text-[0.625rem] px-1.5 py-0.5 rounded-md shrink-0 ${
                                    activeMemoryProjectId === proj.id
                                      ? "bg-violet-500/25 text-violet-200"
                                      : "bg-zinc-800/80 text-zinc-400"
                                  }`}
                                >
                                  {memoryCountByProject[proj.id]}
                                </span>
                              )}
                            </button>

                            {matchingThreads.length === 0 ? (
                              <div className="flex items-center justify-between gap-2 px-2 py-1.5 text-[0.6875rem] text-zinc-500">
                                <span>No threads yet</span>
                                <button
                                  type="button"
                                  onClick={() => onCreateSession(proj.id)}
                                  className="text-violet-300 hover:text-violet-200 font-medium transition"
                                >
                                  + New chat
                                </button>
                              </div>
                            ) : (
                              renderTruncatedSessionList(
                                proj.id,
                                matchingThreads,
                              )
                            )}
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            {/* Unassigned / General Threads */}
            {filteredUnassigned.length > 0 && (
              <div className="space-y-1">
                <div className="px-2 flex items-center justify-between text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                  <span>General</span>
                  <span className="font-mono text-[0.625rem]">
                    {filteredUnassigned.length}
                  </span>
                </div>
                <div
                  className={
                    isMobile
                      ? "rounded-2xl border border-zinc-800/90 bg-zinc-900/45 p-1 space-y-0.5"
                      : "space-y-0.5"
                  }
                >
                  {renderTruncatedSessionList("__general__", filteredUnassigned)}
                </div>
              </div>
            )}
          </>
        )}
      </div>

      {/* Bottom Footer Actions + mTLS Sync Status */}
      <div
        className={`${
          isMobile ? "px-3 pt-2.5 pb-3 safe-bottom" : "px-2.5 pt-2.5 pb-2.5"
        } border-t border-zinc-800/80 bg-zinc-950/60 space-y-2 shrink-0`}
      >
        {canCreateProjects ? (
          <button
            type="button"
            disabled={isProjectBusy}
            onClick={onSelectProjectFolder}
            className={`w-full inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-xs text-zinc-300 transition disabled:opacity-50`}
            title="Select folder from this device"
          >
            <FolderOpen
              className="h-3.5 w-3.5 text-zinc-400"
              aria-hidden="true"
            />
            Select Folder
          </button>
        ) : (
          <button
            type="button"
            disabled={isProjectBusy}
            onClick={onSelectProjectFolder}
            className={`w-full inline-flex items-center justify-center gap-1.5 ${
              isMobile ? "px-2.5 py-2 rounded-full" : "px-2 py-1.5 rounded-full"
            } border border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-xs text-zinc-300 transition disabled:opacity-50`}
            title="Select a read-only folder on this device (Chat & Plan)"
          >
            <FolderOpen
              className="h-3.5 w-3.5 text-zinc-400"
              aria-hidden="true"
            />
            Add Folder
          </button>
        )}

        <div className="flex items-center justify-between gap-2 px-1 text-[0.6875rem] text-zinc-500 font-mono">
          <span className="truncate">mTLS Sync</span>
          {status.online_peers_count > 0 ? (
            <span className="inline-flex items-center gap-1.5 text-emerald-400 shrink-0">
              <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
              {status.online_peers_count} online
            </span>
          ) : (
            <span className="text-zinc-500 shrink-0">Local</span>
          )}
        </div>
      </div>
    </div>
  );
}
