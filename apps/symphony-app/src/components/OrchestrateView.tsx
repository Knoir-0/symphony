import { useEffect, useMemo, useState, type FormEvent, type RefObject } from "react";
import {
  Brain,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Download,
  FolderGit2,
  FolderOpen,
  GitBranch,
  Loader2,
  Menu,
  MessageSquare,
  MessageSquarePlus,
  PanelLeftClose,
  PanelLeftOpen,
  Pencil,
  Play,
  Plus,
  QrCode,
  Radio,
  RefreshCw,
  Send,
  Settings,
  Square,
  TerminalSquare,
  Trash2,
  Wifi,
  X,
} from "lucide-react";
import type {
  AgentMessage,
  ChatSession,
  ElectedConductorView,
  FleetOverviewSnapshot,
  FoundationStatus,
  LiveStreamBlock,
  ModelsInventorySnapshot,
  PairedPeerStatusView,
  QueuedPrompt,
  RegisteredWorkspace,
  SupervisorStatus,
  ThinkingLevel,
  ToolInvocationRecord,
} from "../types";
import { MarkdownContent } from "./MarkdownContent";
import { ToolCallsPanel } from "./ToolCallsPanel";
import { SegmentedControl } from "./ui/SegmentedControl";
import { buildOrchestrateTimeline } from "../orchestrateTimeline";

export type ProjectAddMode = "none" | "clone" | "manual_folder";
export type OrchestrateComposeMode = "chat" | "plan" | "agent";

export interface OrchestrateViewProps {
  status: FoundationStatus;
  fleet: FleetOverviewSnapshot;
  inventory: ModelsInventorySnapshot;
  sup: SupervisorStatus;
  electedConductor: ElectedConductorView | null;
  onlineInferencePeers: PairedPeerStatusView[];
  canServeRemotely: boolean;
  canCreateProjects: boolean;
  isTauri: boolean;
  isServingRemoteCompute: boolean;
  activeTps: number | null;
  lastRoutedLabel: string | null;

  projects: RegisteredWorkspace[];
  expandedProjectIds: Record<string, boolean>;
  activeProjectId: string | null;
  activeProject: RegisteredWorkspace | null;
  projectSessionsMap: Map<string, ChatSession[]>;
  unassignedSessions: ChatSession[];
  sessions: ChatSession[];
  activeGoalId: string | null;
  activeSession: ChatSession | null;
  messages: AgentMessage[];
  toolInvocations: ToolInvocationRecord[];
  liveStreamBlocks: LiveStreamBlock[];
  nodeDisplayLookup: Map<string, string>;

  projectAddMode: ProjectAddMode;
  cloneRepoUrl: string;
  cloneDestDir: string;
  manualFolderPath: string;
  isProjectBusy: boolean;
  isMeshBusy: boolean;
  mobileProjectsOpen: boolean;

  orchestrateRailOpen: boolean;
  composeMode: OrchestrateComposeMode;
  thinkingLevel: ThinkingLevel;
  routePopoverOpen: boolean;
  modelPopoverOpen: boolean;
  targetNodeId: string;
  selectedModelId: string;
  isModelBusy: string | null;
  promptInput: string;
  queuedPrompts: QueuedPrompt[];
  isGenerating: boolean;
  generatingGoalIds: Record<string, boolean>;

  chatEndRef: RefObject<HTMLDivElement | null>;
  composerControlsRef: RefObject<HTMLDivElement | null>;

  onSetSection: (
    section:
      | "orchestrate"
      | "skills"
      | "models"
      | "network"
      | "sharing"
      | "settings",
  ) => void;
  onSetProjectAddMode: (mode: ProjectAddMode) => void;
  onSetCloneRepoUrl: (v: string) => void;
  onSetCloneDestDir: (v: string) => void;
  onSetManualFolderPath: (v: string) => void;
  onSetMobileProjectsOpen: (v: boolean) => void;
  onToggleRail: () => void;
  onSetComposeMode: (mode: OrchestrateComposeMode) => void;
  onSetThinkingLevel: (level: ThinkingLevel) => void;
  onSetRoutePopoverOpen: (v: boolean) => void;
  onSetModelPopoverOpen: (v: boolean) => void;
  onSetTargetNodeId: (id: string) => void;
  onSetSelectedModelId: (id: string) => void;
  onSetPromptInput: (v: string) => void;
  onSetActiveGoalId: (id: string | null) => void;
  onSetActiveProjectId: (id: string | null) => void;

  onToggleProjectExpanded: (projectId: string) => void;
  onSelectProjectFolder: () => void;
  onAddManualFolder: (e: FormEvent) => void;
  onBrowseCloneDest: () => void;
  onCloneProjectRepo: (e: FormEvent) => void;
  onRemoveProject: (project: RegisteredWorkspace) => void;
  onCreateSession: (projectId?: string | null) => void;
  onDeleteSession: (goalId: string) => void;
  onSyncFleet: () => void;
  onLoadModel: (modelId: string) => void;
  onSendPrompt: () => void;
  onStopGeneration: () => void;
  onRemoveQueuedPrompt: (id: string) => void;
  onEditQueuedPrompt: (id: string) => void;
  onClearQueuedPrompts: () => void;
  onRunNextQueuedPrompt: () => void;
  onTriggerFastYield: () => void;
}

function sessionStatusDot(status: string): string | null {
  if (status === "ready_for_review") return "bg-amber-400";
  if (status === "running" || status === "planning")
    return "bg-violet-400 animate-pulse";
  if (status === "merged") return "bg-emerald-400";
  if (status === "failed") return "bg-rose-400";
  return null;
}

function sessionStatusBadge(status: string) {
  if (status === "ready_for_review") {
    return (
      <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-amber-400/30 bg-amber-500/15 text-amber-200 text-[11px] font-medium shrink-0">
        Review
      </span>
    );
  }
  if (status === "running" || status === "planning") {
    return (
      <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-violet-400/30 bg-violet-500/15 text-violet-200 text-[11px] font-medium shrink-0">
        <span className="h-1.5 w-1.5 rounded-full bg-violet-400 animate-pulse" />
        Running
      </span>
    );
  }
  if (status === "merged") {
    return (
      <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-emerald-400/30 bg-emerald-500/15 text-emerald-200 text-[11px] font-medium shrink-0">
        Merged
      </span>
    );
  }
  return null;
}

function formatShortTime(iso: string): string {
  const dt = new Date(iso);
  if (Number.isNaN(dt.getTime())) return "";
  return dt.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function OrchestrateView(props: OrchestrateViewProps) {
  const {
    status,
    fleet,
    inventory,
    sup,
    electedConductor,
    onlineInferencePeers,
    canServeRemotely,
    canCreateProjects,
    isTauri,
    isServingRemoteCompute,
    activeTps,
    lastRoutedLabel,
    projects,
    expandedProjectIds,
    activeProjectId,
    activeProject,
    projectSessionsMap,
    unassignedSessions,
    sessions,
    activeGoalId,
    activeSession,
    messages,
    toolInvocations,
    liveStreamBlocks,
    nodeDisplayLookup,
    projectAddMode,
    cloneRepoUrl,
    cloneDestDir,
    manualFolderPath,
    isProjectBusy,
    isMeshBusy,
    mobileProjectsOpen,
    orchestrateRailOpen,
    composeMode,
    thinkingLevel,
    routePopoverOpen,
    modelPopoverOpen,
    targetNodeId,
    selectedModelId,
    isModelBusy,
    promptInput,
    queuedPrompts,
    isGenerating,
    generatingGoalIds,
    chatEndRef,
    composerControlsRef,
    onSetSection,
    onSetProjectAddMode,
    onSetCloneRepoUrl,
    onSetCloneDestDir,
    onSetManualFolderPath,
    onSetMobileProjectsOpen,
    onToggleRail,
    onSetComposeMode,
    onSetThinkingLevel,
    onSetRoutePopoverOpen,
    onSetModelPopoverOpen,
    onSetTargetNodeId,
    onSetSelectedModelId,
    onSetPromptInput,
    onSetActiveGoalId,
    onSetActiveProjectId,
    onToggleProjectExpanded,
    onSelectProjectFolder,
    onAddManualFolder,
    onBrowseCloneDest,
    onCloneProjectRepo,
    onRemoveProject,
    onCreateSession,
    onDeleteSession,
    onSyncFleet,
    onLoadModel,
    onSendPrompt,
    onStopGeneration,
    onRemoveQueuedPrompt,
    onEditQueuedPrompt,
    onClearQueuedPrompts,
    onRunNextQueuedPrompt,
    onTriggerFastYield,
  } = props;

  const [mobileRuntimeSheetOpen, setMobileRuntimeSheetOpen] = useState(false);
  const [confirmDeleteSessionId, setConfirmDeleteSessionId] = useState<
    string | null
  >(null);
  const [confirmRemoveProjectId, setConfirmRemoveProjectId] = useState<
    string | null
  >(null);

  const timeline = useMemo(
    () => buildOrchestrateTimeline(messages, toolInvocations),
    [messages, toolInvocations],
  );

  useEffect(() => {
    if (!mobileProjectsOpen && !mobileRuntimeSheetOpen) return;
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        onSetMobileProjectsOpen(false);
        setMobileRuntimeSheetOpen(false);
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [mobileProjectsOpen, mobileRuntimeSheetOpen, onSetMobileProjectsOpen]);

  const selectedPeer = onlineInferencePeers.find(
    (p) => p.node_id === targetNodeId,
  );
  const selectedLocalModel =
    inventory.installed.find((m) => m.model_id === selectedModelId) ??
    inventory.installed[0] ??
    null;

  const isLocalModelWarm =
    sup.state === "ready" &&
    selectedLocalModel != null &&
    sup.loaded_model_id === selectedLocalModel.model_id;

  const showLocalModelControl =
    inventory.installed.length > 0 &&
    (targetNodeId === "local" || targetNodeId === "auto");

  const routeShortLabel =
    targetNodeId === "auto"
      ? electedConductor
        ? `Auto · ${electedConductor.display_name}`
        : "Auto · Best Node"
      : targetNodeId === "local"
        ? status.display_name
        : selectedPeer
          ? selectedPeer.display_name
          : "Auto · Best Node";

  const routeStatusDotClass =
    targetNodeId === "local"
      ? sup.state === "ready"
        ? "bg-emerald-400"
        : "bg-zinc-400"
      : selectedPeer
        ? "bg-emerald-400"
        : sup.state === "ready" || canServeRemotely
          ? "bg-emerald-400"
          : "bg-amber-400";

  const renderAddProjectForms = () => (
    <>
      {canCreateProjects && projectAddMode === "clone" && (
        <form
          onSubmit={onCloneProjectRepo}
          className="mb-3 rounded-xl border border-violet-500/30 bg-zinc-950/90 p-3 space-y-2"
        >
          <div className="flex items-center justify-between text-xs font-medium text-violet-300">
            <span>Clone Repository</span>
            <button
              type="button"
              onClick={() => onSetProjectAddMode("none")}
              className="text-zinc-400 hover:text-zinc-200 p-0.5"
              aria-label="Close clone form"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
          <input
            type="text"
            required
            value={cloneRepoUrl}
            onChange={(e) => onSetCloneRepoUrl(e.target.value)}
            placeholder="https://github.com/org/repo.git"
            className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
          />
          <div className="flex items-center gap-1.5">
            <input
              type="text"
              value={cloneDestDir}
              onChange={(e) => onSetCloneDestDir(e.target.value)}
              placeholder="Folder (default ~/SymphonyProjects)"
              className="flex-1 min-w-0 rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            {isTauri && (
              <button
                type="button"
                onClick={onBrowseCloneDest}
                className="p-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-200 shrink-0"
                title="Choose destination parent folder"
              >
                <FolderOpen className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
          <button
            type="submit"
            disabled={isProjectBusy || !cloneRepoUrl.trim()}
            className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {isProjectBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <GitBranch className="h-3.5 w-3.5" />
            )}
            {isProjectBusy ? "Cloning…" : "Clone & Add Project"}
          </button>
        </form>
      )}

      {canCreateProjects && projectAddMode === "manual_folder" && (
        <form
          onSubmit={onAddManualFolder}
          className="mb-3 rounded-xl border border-violet-500/30 bg-zinc-950/90 p-3 space-y-2"
        >
          <div className="flex items-center justify-between text-xs font-medium text-violet-300">
            <span>Add Folder Path</span>
            <button
              type="button"
              onClick={() => onSetProjectAddMode("none")}
              className="text-zinc-400 hover:text-zinc-200 p-0.5"
              aria-label="Close folder form"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
          <input
            type="text"
            required
            value={manualFolderPath}
            onChange={(e) => onSetManualFolderPath(e.target.value)}
            placeholder="/Users/you/projects/my-app"
            className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
          />
          <button
            type="submit"
            disabled={isProjectBusy || !manualFolderPath.trim()}
            className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {isProjectBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <FolderOpen className="h-3.5 w-3.5" />
            )}
            Add Project Folder
          </button>
        </form>
      )}
    </>
  );

  const renderProjectsTree = (compactMobile: boolean) => {
    const renderUnassignedSection = () => {
      if (unassignedSessions.length === 0) return null;
      return (
        <div className="pt-2.5 mt-2.5 border-t border-zinc-800/80 space-y-1">
          <div className="px-2 text-[11px] font-semibold uppercase tracking-wider text-zinc-500">
            General ({unassignedSessions.length})
          </div>
          {unassignedSessions.map((sess) => {
            const dotClass = generatingGoalIds[sess.id]
              ? "bg-violet-400 animate-pulse"
              : sessionStatusDot(sess.status);
            return (
              <div
                key={sess.id}
                onClick={() => {
                  onSetActiveGoalId(sess.id);
                  if (compactMobile) onSetMobileProjectsOpen(false);
                }}
                className={`group flex items-center justify-between gap-1 rounded-lg px-2.5 py-1.5 text-xs cursor-pointer transition ${
                  activeGoalId === sess.id
                    ? "bg-violet-500/15 text-violet-100 border border-violet-500/30 font-medium"
                    : "text-zinc-300 hover:bg-zinc-800/50 border border-transparent"
                }`}
              >
                <span className="flex items-center gap-1.5 min-w-0">
                  {dotClass ? (
                    <span
                      className={`h-1.5 w-1.5 rounded-full shrink-0 ${dotClass}`}
                    />
                  ) : (
                    <MessageSquare className="h-3 w-3 shrink-0 opacity-60" />
                  )}
                  <span className="truncate">{sess.title}</span>
                </span>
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
                      className="px-1.5 py-0.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white text-[10px] font-medium transition"
                    >
                      Delete
                    </button>
                    <button
                      type="button"
                      onClick={() => setConfirmDeleteSessionId(null)}
                      className="px-1 py-0.5 rounded-md text-zinc-400 hover:text-zinc-200 text-[10px] transition"
                    >
                      Cancel
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      setConfirmDeleteSessionId(sess.id);
                    }}
                    className={`${
                      compactMobile
                        ? "text-zinc-500"
                        : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100 text-zinc-500"
                    } hover:text-rose-400 transition p-1 rounded shrink-0`}
                    aria-label={`Delete chat ${sess.title}`}
                    title="Delete chat"
                  >
                    <Trash2 className="h-3 w-3" />
                  </button>
                )}
              </div>
            );
          })}
        </div>
      );
    };

    if (projects.length === 0) {
      return (
        <div>
          <div className="rounded-xl border border-dashed border-zinc-800 bg-zinc-950/40 p-4 text-center space-y-3">
            <div className="mx-auto h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-400/25 flex items-center justify-center text-violet-300">
              <FolderGit2 className="h-4 w-4" />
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
                    className="w-full inline-flex items-center justify-center gap-2 px-3 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    {isProjectBusy ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <FolderOpen className="h-3.5 w-3.5" />
                    )}
                    Select Folder
                  </button>
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={() => onSetProjectAddMode("clone")}
                    className="w-full inline-flex items-center justify-center gap-2 px-3 py-2 rounded-xl bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
                  >
                    <GitBranch className="h-3.5 w-3.5 text-violet-300" />
                    Clone Repository
                  </button>
                </div>
              </>
            ) : (
              <>
                <div className="space-y-1">
                  <div className="text-xs font-medium text-zinc-200">
                    Waiting for projects
                  </div>
                  <p className="text-xs text-zinc-400 leading-relaxed">
                    Projects created on paired desktop or laptop devices sync here
                    automatically.
                  </p>
                </div>
                <button
                  type="button"
                  disabled={isMeshBusy}
                  onClick={() =>
                    fleet.paired_peers.length > 0
                      ? onSyncFleet()
                      : onSetSection("network")
                  }
                  className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  {fleet.paired_peers.length > 0 ? (
                    <>
                      <RefreshCw
                        className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
                      />
                      Sync Network
                    </>
                  ) : (
                    <>
                      <QrCode className="h-3.5 w-3.5" />
                      Connect in Network
                    </>
                  )}
                </button>
              </>
            )}
          </div>
          {renderUnassignedSection()}
        </div>
      );
    }

    return (
      <div className="space-y-1">
        {projects.map((proj) => {
          const isExpanded = !!expandedProjectIds[proj.id];
          const projChats = projectSessionsMap.get(proj.id) ?? [];
          const isLocalOwner =
            !proj.owner_node_id || proj.owner_node_id === status.node_id;
          const isOrphanedRemote =
            !isLocalOwner &&
            !!proj.owner_node_id &&
            !fleet.paired_peers.some(
              (peer) => peer.node_id === proj.owner_node_id,
            );
          const canRemoveProject =
            (canCreateProjects && isLocalOwner) || isOrphanedRemote;

          return (
            <div key={proj.id} className="space-y-0.5">
              <div
                className={`group flex items-center justify-between gap-1 rounded-xl px-2 py-1.5 text-xs transition ${
                  activeProjectId === proj.id
                    ? "bg-zinc-800/75 text-zinc-100"
                    : "text-zinc-300 hover:bg-zinc-800/40"
                }`}
              >
                <button
                  type="button"
                  onClick={() => onToggleProjectExpanded(proj.id)}
                  className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                  title={proj.root_path}
                >
                  {isExpanded ? (
                    <ChevronDown className="h-3.5 w-3.5 text-zinc-400 shrink-0" />
                  ) : (
                    <ChevronRight className="h-3.5 w-3.5 text-zinc-400 shrink-0" />
                  )}
                  <FolderGit2 className="h-3.5 w-3.5 text-violet-400 shrink-0" />
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium">{proj.name}</div>
                    {!isLocalOwner && proj.owner_display_name && (
                      <div className="text-[11px] text-zinc-500 truncate">
                        on {proj.owner_display_name}
                      </div>
                    )}
                  </div>
                </button>

                <div className="flex items-center gap-0.5 shrink-0">
                  <span className="text-[11px] font-mono text-zinc-500 px-1">
                    {projChats.length}
                  </span>
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      onCreateSession(proj.id);
                    }}
                    className="p-1 rounded-md text-zinc-400 hover:text-violet-200 hover:bg-violet-500/20 transition"
                    aria-label={`New chat in ${proj.name}`}
                    title={`New chat in ${proj.name}`}
                  >
                    <Plus className="h-3.5 w-3.5" />
                  </button>
                  {canRemoveProject &&
                    (confirmRemoveProjectId === proj.id ? (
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
                          className="px-1.5 py-0.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white text-[10px] font-medium transition"
                        >
                          Remove
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmRemoveProjectId(null)}
                          className="px-1 py-0.5 rounded-md text-zinc-400 hover:text-zinc-200 text-[10px] transition"
                        >
                          Cancel
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          setConfirmRemoveProjectId(proj.id);
                        }}
                        className="p-1 rounded-md text-zinc-500 hover:text-rose-400 hover:bg-rose-500/10 transition"
                        aria-label={`Remove project ${proj.name}`}
                        title={`Remove project ${proj.name}`}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    ))}
                </div>
              </div>

              {isExpanded && (
                <div className="ml-3.5 pl-2.5 border-l border-zinc-800/80 space-y-0.5 py-0.5">
                  {projChats.length === 0 ? (
                    <button
                      type="button"
                      onClick={() => onCreateSession(proj.id)}
                      className="w-full text-left px-2.5 py-1.5 rounded-lg text-xs text-zinc-500 hover:text-violet-300 hover:bg-zinc-800/40 transition"
                    >
                      + New chat
                    </button>
                  ) : (
                    projChats.map((sess) => {
                      const dotClass = generatingGoalIds[sess.id]
                        ? "bg-violet-400 animate-pulse"
                        : sessionStatusDot(sess.status);
                      return (
                        <div
                          key={sess.id}
                          onClick={() => {
                            onSetActiveGoalId(sess.id);
                            onSetActiveProjectId(proj.id);
                            if (compactMobile) onSetMobileProjectsOpen(false);
                          }}
                          className={`group/chat flex items-center justify-between gap-1.5 rounded-lg px-2.5 py-1.5 text-xs cursor-pointer transition ${
                            activeGoalId === sess.id
                              ? "bg-violet-500/15 text-violet-100 border border-violet-500/30 font-medium"
                              : "text-zinc-300 hover:bg-zinc-800/50 border border-transparent"
                          }`}
                        >
                          <span className="flex items-center gap-1.5 min-w-0">
                            {dotClass ? (
                              <span
                                className={`h-1.5 w-1.5 rounded-full shrink-0 ${dotClass}`}
                              />
                            ) : (
                              <MessageSquare className="h-3 w-3 shrink-0 opacity-60" />
                            )}
                            <span className="truncate">{sess.title}</span>
                          </span>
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
                                className="px-1.5 py-0.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white text-[10px] font-medium transition"
                              >
                                Delete
                              </button>
                              <button
                                type="button"
                                onClick={() => setConfirmDeleteSessionId(null)}
                                className="px-1 py-0.5 rounded-md text-zinc-400 hover:text-zinc-200 text-[10px] transition"
                              >
                                Cancel
                              </button>
                            </div>
                          ) : (
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                setConfirmDeleteSessionId(sess.id);
                              }}
                              className={`${
                                compactMobile
                                  ? "text-zinc-500"
                                  : "opacity-0 group-hover/chat:opacity-100 focus-visible:opacity-100 text-zinc-500"
                              } hover:text-rose-400 transition p-1 rounded shrink-0`}
                              aria-label={`Delete chat ${sess.title}`}
                              title="Delete chat"
                            >
                              <Trash2 className="h-3 w-3" />
                            </button>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>
              )}
            </div>
          );
        })}

        {renderUnassignedSection()}
      </div>
    );
  };

  const modeDisplayLabel =
    composeMode === "agent"
      ? "Agent"
      : composeMode === "plan"
        ? "Plan"
        : "Chat";

  const modeAccentTextClass =
    composeMode === "agent"
      ? "text-emerald-400"
      : composeMode === "plan"
        ? "text-violet-300"
        : "text-zinc-300";

  const mobileStatusSubtitle = (() => {
    const parts: string[] = [];
    if (isServingRemoteCompute) parts.push("Serving compute");
    if (activeProject) parts.push(activeProject.name);
    if (activeTps != null) {
      parts.push(`${activeTps.toFixed(1)} tok/s`);
    } else if (sup.state === "ready") {
      parts.push(`Warm · ${sup.backend}`);
    } else if (canServeRemotely) {
      parts.push(
        `${onlineInferencePeers.length} LAN peer${onlineInferencePeers.length > 1 ? "s" : ""}`,
      );
    } else if (electedConductor) {
      parts.push(electedConductor.display_name);
    } else {
      parts.push("mTLS 1.3");
    }
    return parts.join(" · ");
  })();

  const activeSessionDotClass = activeSession
    ? sessionStatusDot(activeSession.status)
    : null;

  return (
    <section className="flex-1 flex flex-col min-h-0">
      {/* Option A: Edge-to-Edge Unified Canvas */}
      <div className="flex-1 flex min-h-0 overflow-hidden bg-zinc-950">
        {/* Desktop Collapsible Quiet Project Rail */}
        {orchestrateRailOpen && (
          <aside className="hidden lg:flex lg:w-64 shrink-0 border-r border-zinc-800/80 bg-zinc-900/35 p-3 flex-col justify-between">
            <div className="flex flex-col min-h-0 flex-1">
              <div className="flex items-center justify-between gap-2 px-1.5 mb-3">
                <span className="text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                  Projects ({projects.length})
                </span>
                {canCreateProjects && (
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      disabled={isProjectBusy}
                      onClick={onSelectProjectFolder}
                      className="p-1.5 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 hover:text-zinc-50 text-zinc-300 transition disabled:opacity-50"
                      title="Select folder from this device"
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                    </button>
                    <button
                      type="button"
                      disabled={isProjectBusy}
                      onClick={() =>
                        onSetProjectAddMode(
                          projectAddMode === "clone" ? "none" : "clone",
                        )
                      }
                      className={`p-1.5 rounded-lg border transition disabled:opacity-50 ${
                        projectAddMode === "clone"
                          ? "bg-violet-600 border-violet-500 text-white"
                          : "border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 hover:text-zinc-50 text-zinc-300"
                      }`}
                      title="Clone a Git repository"
                    >
                      <GitBranch className="h-3.5 w-3.5" />
                    </button>
                  </div>
                )}
              </div>

              {renderAddProjectForms()}

              <div className="overflow-y-auto pr-0.5 flex-1">
                {renderProjectsTree(false)}
              </div>
            </div>

            <div className="pt-3 mt-2 border-t border-zinc-800/80 flex items-center justify-between gap-2 px-1.5 text-[11px] text-zinc-500 font-mono">
              <span className="truncate">
                mTLS Sync · {sessions.length}
              </span>
              {status.online_peers_count > 0 ? (
                <span className="inline-flex items-center gap-1.5 text-emerald-400 shrink-0">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                  {status.online_peers_count} online
                </span>
              ) : (
                <span className="text-zinc-500 shrink-0">Local</span>
              )}
            </div>
          </aside>
        )}

        {/* Main Studio Conversation Column */}
        <div className="flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
          {/* Mobile / Tablet Compact Single-Row Top Bar (replaces 3 stacked headers) */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <button
              type="button"
              onClick={() => onSetMobileProjectsOpen(true)}
              aria-label="Open projects and chats"
              className="h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
            >
              <Menu className="h-4 w-4" />
            </button>

            <button
              type="button"
              onClick={() => onSetMobileProjectsOpen(true)}
              className="flex-1 min-w-0 text-left px-1 py-0.5 rounded-lg hover:bg-zinc-900/60 transition"
            >
              <div className="flex items-center gap-1.5 min-w-0">
                <span className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                  {activeSession?.title ??
                    (activeProject ? activeProject.name : "Symphony")}
                </span>
                {activeSessionDotClass && (
                  <span
                    className={`h-1.5 w-1.5 rounded-full shrink-0 ${activeSessionDotClass}`}
                  />
                )}
              </div>
              <div className="text-[11px] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                {mobileStatusSubtitle}
              </div>
            </button>

            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                onClick={() => onSetSection("settings")}
                aria-label="Open settings"
                title="Settings"
                className="md:hidden h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-300 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
              >
                <Settings className="h-4 w-4" />
              </button>
              <button
                type="button"
                onClick={() => onCreateSession(activeProject?.id ?? null)}
                className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                title="New chat"
              >
                <MessageSquarePlus className="h-3.5 w-3.5" />
                <span>New</span>
              </button>
            </div>
          </header>

          {/* Desktop Unified Breadcrumb Header */}
          <header className="hidden lg:flex items-center justify-between gap-3 px-4 py-2.5 border-b border-zinc-800/80 bg-zinc-900/35 shrink-0">
            <div className="flex items-center gap-2 min-w-0">
              <button
                type="button"
                onClick={onToggleRail}
                className="p-1.5 rounded-lg border border-zinc-800 bg-zinc-900/80 text-zinc-400 hover:text-zinc-100 hover:border-zinc-700 transition shrink-0"
                title={
                  orchestrateRailOpen
                    ? "Collapse projects rail"
                    : "Show projects rail"
                }
              >
                {orchestrateRailOpen ? (
                  <PanelLeftClose className="h-3.5 w-3.5" />
                ) : (
                  <PanelLeftOpen className="h-3.5 w-3.5" />
                )}
              </button>

              {activeProject && (
                <>
                  <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                    <FolderGit2 className="h-3.5 w-3.5 text-violet-400" />
                    <span>{activeProject.name}</span>
                  </span>
                  <span className="text-zinc-600 text-xs">/</span>
                </>
              )}

              <span className="text-sm font-medium text-zinc-100 truncate">
                {activeSession?.title ??
                  (activeProject ? "New Chat" : "Symphony Studio")}
              </span>

              {activeSession && sessionStatusBadge(activeSession.status)}
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {isServingRemoteCompute && (
                <span className="inline-flex items-center gap-1.5 pl-2.5 pr-1.5 py-1 rounded-full border border-violet-400/40 bg-violet-500/15 text-violet-200 text-xs font-medium">
                  <span className="h-1.5 w-1.5 rounded-full bg-violet-400 animate-pulse" />
                  Serving compute
                  <button
                    type="button"
                    onClick={onTriggerFastYield}
                    className="ml-1 px-1.5 py-0.5 rounded-full bg-rose-500/20 hover:bg-rose-500/35 text-rose-200 text-[10px] font-medium transition"
                    title="Stop serving remote compute on this device"
                  >
                    Stop
                  </button>
                </span>
              )}

              {activeTps != null ? (
                <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-emerald-500/25 bg-emerald-500/10 text-emerald-300 text-xs font-mono">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                  {activeTps.toFixed(1)} tok/s
                </span>
              ) : sup.state === "ready" ? (
                <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-emerald-500/25 bg-emerald-500/10 text-emerald-300 text-xs font-mono">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                  Warm · {sup.backend}
                </span>
              ) : canServeRemotely ? (
                <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-violet-400/25 bg-violet-500/10 text-violet-200 text-xs font-mono">
                  <Wifi className="h-3 w-3" />
                  {onlineInferencePeers.length} LAN peer
                  {onlineInferencePeers.length > 1 ? "s" : ""}
                </span>
              ) : null}

              <button
                type="button"
                onClick={() => onCreateSession(activeProject?.id ?? null)}
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
              >
                <Plus className="h-3.5 w-3.5" />
                New
              </button>
            </div>
          </header>

          {/* Airy, Centered Messages Stream */}
          <div className="flex-1 overflow-y-auto min-h-0 px-3.5 sm:px-6 py-4 sm:py-6">
            <div className="max-w-3xl mx-auto h-full flex flex-col">
              {timeline.length === 0 &&
              liveStreamBlocks.length === 0 &&
              !isGenerating ? (
                <div className="flex-1 flex flex-col items-center justify-center text-center max-w-md mx-auto py-10 space-y-4">
                  <div className="h-11 w-11 rounded-2xl bg-violet-500/15 border border-violet-400/25 flex items-center justify-center text-violet-300">
                    {projects.length === 0 ? (
                      <FolderGit2 className="h-5 w-5" />
                    ) : (
                      <TerminalSquare className="h-5 w-5" />
                    )}
                  </div>

                  <div className="space-y-1.5">
                    <h3 className="text-base font-semibold tracking-tight text-zinc-100">
                      {activeProject
                        ? activeProject.name
                        : projects.length === 0
                          ? "Get Started with a Project"
                          : "Symphony Calm Studio"}
                    </h3>
                    <p className="text-xs text-zinc-400 leading-relaxed">
                      {projects.length === 0 && canCreateProjects ? (
                        "Select a local folder or clone a Git repository on this device. Projects and chats sync automatically across your mTLS 1.3 mesh."
                      ) : projects.length === 0 && !canCreateProjects ? (
                        "Create a project on a paired desktop or laptop device. It will appear here automatically so you can orchestrate from mobile."
                      ) : (
                        <>
                          Shared across your connected mesh and executed locally
                          on{" "}
                          <span className="text-zinc-200 font-medium">
                            {status.hardware.gpu_name}
                          </span>{" "}
                          or routed to idle LAN peers.
                        </>
                      )}
                    </p>
                  </div>

                  {projects.length === 0 && canCreateProjects && (
                    <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                      <button
                        type="button"
                        disabled={isProjectBusy}
                        onClick={onSelectProjectFolder}
                        className="inline-flex items-center gap-2 px-4 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        <FolderOpen className="h-4 w-4" />
                        Select Folder
                      </button>
                      <button
                        type="button"
                        disabled={isProjectBusy}
                        onClick={() => onSetProjectAddMode("clone")}
                        className="inline-flex items-center gap-2 px-4 py-2 rounded-xl border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
                      >
                        <GitBranch className="h-4 w-4 text-violet-300" />
                        Clone Repository
                      </button>
                    </div>
                  )}

                  {projects.length > 0 &&
                    (inventory.installed.length > 0 || canServeRemotely) && (
                      <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                        {[
                          `Summarize the architecture of ${activeProject?.name ?? "this project"}`,
                          "Suggest high-impact refactors or tests",
                          "Trace the latest bug or edge case",
                        ].map((suggestion) => (
                          <button
                            key={suggestion}
                            type="button"
                            onClick={() => onSetPromptInput(suggestion)}
                            className="px-3 py-1.5 rounded-xl border border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-xs text-zinc-300 transition"
                          >
                            {suggestion}
                          </button>
                        ))}
                      </div>
                    )}
                </div>
              ) : (
                <div className="space-y-5">
                  {timeline.map((entry, entryIdx) => {
                    if (entry.kind === "user") {
                      return (
                        <div key={entry.id} className="flex justify-end">
                          <div className="max-w-[85%] rounded-2xl rounded-br-md px-4 py-3 text-sm leading-relaxed whitespace-pre-wrap break-words bg-violet-600 text-white shadow-sm">
                            {entry.message.content}
                          </div>
                        </div>
                      );
                    }

                    const senderLabel = entry.sender_node_id
                      ? nodeDisplayLookup.get(entry.sender_node_id) ??
                        entry.sender_node_id
                      : sup.loaded_model_name || "Local LLM";
                    const timeLabel = formatShortTime(entry.created_at);
                    const isLastEntry = entryIdx === timeline.length - 1;
                    const sessionRunning =
                      !isGenerating &&
                      (activeSession?.status === "running" ||
                        activeSession?.status === "planning");

                    return (
                      <div key={entry.id} className="space-y-2">
                        {entry.hasMessageHeader && (
                          <div className="flex items-center gap-2 px-1 text-xs text-zinc-400">
                            <span className="h-2 w-2 rounded-full bg-violet-400 shrink-0" />
                            <span className="font-medium text-zinc-200 truncate">
                              {senderLabel}
                            </span>
                            {entry.sender_role !== "conductor" && (
                              <span className="px-1.5 py-0.5 rounded-md bg-zinc-800 text-[11px] font-mono text-zinc-300 uppercase">
                                {entry.sender_role}
                              </span>
                            )}
                            {timeLabel && (
                              <span className="ml-auto text-[11px] text-zinc-500 font-mono shrink-0">
                                {timeLabel}
                              </span>
                            )}
                          </div>
                        )}
                        {entry.blocks.map((block, blockIdx) => {
                          if (block.kind === "tools") {
                            const isTrailingLive =
                              isLastEntry &&
                              blockIdx === entry.blocks.length - 1 &&
                              sessionRunning;
                            return (
                              <ToolCallsPanel
                                key={block.id}
                                items={block.items}
                                isRunning={isTrailingLive}
                              />
                            );
                          }
                          return (
                            <div
                              key={block.id}
                              className="rounded-2xl border border-zinc-800/90 bg-zinc-900/60 px-4 py-3.5 text-zinc-100"
                            >
                              <MarkdownContent content={block.message.content} />
                            </div>
                          );
                        })}
                      </div>
                    );
                  })}

                  {isGenerating && (
                    <div className="space-y-2">
                      <div className="flex items-center gap-2 px-1 text-xs text-violet-300">
                        <Loader2 className="h-3 w-3 animate-spin" />
                        <span>Streaming over Symphony runtime…</span>
                      </div>
                      {liveStreamBlocks.length === 0 ? (
                        <div className="rounded-2xl border border-violet-500/35 bg-zinc-900/60 px-4 py-3.5 text-zinc-100">
                          <span className="text-sm text-zinc-400">
                            Thinking…
                          </span>
                        </div>
                      ) : (
                        <>
                          {liveStreamBlocks.map((block) => {
                            if (block.kind === "tools") {
                              const hasRunningTool = block.items.some(
                                (t) => t.status === "running",
                              );
                              return (
                                <ToolCallsPanel
                                  key={block.id}
                                  items={block.items}
                                  isRunning={hasRunningTool}
                                />
                              );
                            }
                            return (
                              <div
                                key={block.id}
                                className="rounded-2xl border border-violet-500/35 bg-zinc-900/60 px-4 py-3.5 text-zinc-100"
                              >
                                <MarkdownContent content={block.content} />
                              </div>
                            );
                          })}
                          {(() => {
                            const lastBlock =
                              liveStreamBlocks[liveStreamBlocks.length - 1];
                            if (
                              lastBlock &&
                              lastBlock.kind === "tools" &&
                              !lastBlock.items.some(
                                (t) => t.status === "running",
                              )
                            ) {
                              return (
                                <div className="px-1 text-xs text-zinc-400">
                                  Thinking…
                                </div>
                              );
                            }
                            return null;
                          })()}
                        </>
                      )}
                    </div>
                  )}
                  <div ref={chatEndRef} />
                </div>
              )}
            </div>
          </div>

          {/* Unified Adaptive Composer (Flush on Mobile, Floating on Desktop) */}
          <div className="px-3 pt-2 pb-2.5 border-t border-zinc-800/80 bg-zinc-950/95 sm:border-t-0 sm:bg-transparent sm:px-6 sm:pb-4 sm:pt-2 shrink-0">
            <div
              ref={composerControlsRef}
              className="max-w-3xl mx-auto relative rounded-2xl border border-zinc-800 bg-zinc-900/80 sm:bg-zinc-900 p-2 sm:p-2.5 sm:shadow-lg sm:shadow-black/25 focus-within:border-violet-500/70 focus-within:ring-1 focus-within:ring-violet-500/25 transition"
            >
              {/* Desktop Route Target Popover */}
              {routePopoverOpen && (
                <div className="hidden sm:block absolute bottom-full left-2 mb-2 w-72 max-w-[calc(100%-1rem)] rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1.5 z-30 space-y-0.5">
                  <div className="px-2.5 py-1 text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                    Route Execution To
                  </div>

                  <button
                    type="button"
                    onClick={() => {
                      onSetTargetNodeId("auto");
                      onSetRoutePopoverOpen(false);
                    }}
                    className={`w-full text-left px-2.5 py-2 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                      targetNodeId === "auto"
                        ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                        : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="font-medium flex items-center gap-1.5">
                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shrink-0" />
                        <span>Auto (Best Node)</span>
                      </div>
                      <div className="text-[11px] text-zinc-400 truncate">
                        {electedConductor
                          ? `Conductor: ${electedConductor.display_name}`
                          : "Local or fastest idle LAN peer"}
                      </div>
                    </div>
                    {targetNodeId === "auto" && (
                      <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" />
                    )}
                  </button>

                  <button
                    type="button"
                    onClick={() => {
                      onSetTargetNodeId("local");
                      onSetRoutePopoverOpen(false);
                    }}
                    className={`w-full text-left px-2.5 py-2 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                      targetNodeId === "local"
                        ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                        : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="font-medium flex items-center gap-1.5">
                        <span
                          className={`h-1.5 w-1.5 rounded-full shrink-0 ${
                            sup.state === "ready"
                              ? "bg-emerald-400"
                              : "bg-zinc-500"
                          }`}
                        />
                        <span className="truncate">
                          {status.display_name} (Local)
                        </span>
                      </div>
                      <div className="text-[11px] text-zinc-400 truncate">
                        {sup.loaded_model_name ||
                          selectedLocalModel?.display_name ||
                          "No local model loaded"}
                      </div>
                    </div>
                    {targetNodeId === "local" && (
                      <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" />
                    )}
                  </button>

                  {onlineInferencePeers.map((peer) => (
                    <button
                      key={peer.node_id}
                      type="button"
                      onClick={() => {
                        onSetTargetNodeId(peer.node_id);
                        onSetRoutePopoverOpen(false);
                      }}
                      className={`w-full text-left px-2.5 py-2 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                        targetNodeId === peer.node_id
                          ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                          : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="font-medium flex items-center gap-1.5">
                          <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shrink-0" />
                          <span className="truncate">{peer.display_name}</span>
                        </div>
                        <div className="text-[11px] text-zinc-400 truncate font-mono">
                          {peer.manifest?.compute.loaded_model || "LAN Peer"}
                          {peer.manifest?.compute.bench_tok_per_sec
                            ? ` · ${peer.manifest.compute.bench_tok_per_sec.toFixed(0)} t/s`
                            : ""}
                        </div>
                      </div>
                      {targetNodeId === peer.node_id && (
                        <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" />
                      )}
                    </button>
                  ))}
                </div>
              )}

              {/* Desktop Local Model Popover */}
              {modelPopoverOpen && showLocalModelControl && (
                <div className="hidden sm:block absolute bottom-full left-2 sm:left-44 mb-2 w-72 max-w-[calc(100%-1rem)] rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1.5 z-30 space-y-1">
                  <div className="flex items-center justify-between px-2.5 py-1">
                    <span className="text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                      Local Model
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        onSetModelPopoverOpen(false);
                        onSetSection("models");
                      }}
                      className="text-[11px] text-violet-300 hover:text-violet-200"
                    >
                      Manage →
                    </button>
                  </div>

                  <div className="max-h-52 overflow-y-auto space-y-0.5">
                    {inventory.installed.map((m) => {
                      const isSelected = m.model_id === selectedLocalModel?.model_id;
                      const isWarm =
                        sup.state === "ready" && sup.loaded_model_id === m.model_id;
                      return (
                        <button
                          key={m.model_id}
                          type="button"
                          onClick={() => {
                            onSetSelectedModelId(m.model_id);
                          }}
                          className={`w-full text-left px-2.5 py-2 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                            isSelected
                              ? "bg-violet-500/15 border border-violet-500/35 text-violet-100"
                              : "hover:bg-zinc-800/80 text-zinc-200 border border-transparent"
                          }`}
                        >
                          <div className="min-w-0">
                            <div className="font-medium truncate">
                              {m.display_name}
                            </div>
                            <div className="text-[11px] text-zinc-400 font-mono">
                              {m.quantization}
                              {isWarm ? ` · Warm (${sup.backend})` : ""}
                            </div>
                          </div>
                          {isWarm ? (
                            <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                          ) : isSelected ? (
                            <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" />
                          ) : null}
                        </button>
                      );
                    })}
                  </div>

                  {selectedLocalModel && !isLocalModelWarm && (
                    <div className="pt-1 border-t border-zinc-800">
                      <button
                        type="button"
                        disabled={isModelBusy === selectedLocalModel.model_id}
                        onClick={() => {
                          onLoadModel(selectedLocalModel.model_id);
                          onSetModelPopoverOpen(false);
                        }}
                        className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        {isModelBusy === selectedLocalModel.model_id ? (
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <Play className="h-3.5 w-3.5" />
                        )}
                        Load {selectedLocalModel.display_name} Locally
                      </button>
                    </div>
                  )}
                </div>
              )}

              {/* Queued Follow-Up Prompts Tray */}
              {queuedPrompts.length > 0 && (
                <div className="mb-1.5 rounded-xl border border-zinc-800/90 bg-zinc-950/75 px-2.5 py-2 space-y-1.5">
                  <div className="flex items-center justify-between gap-2 text-[11px]">
                    <div className="flex items-center gap-1.5 text-zinc-400 font-medium">
                      <Clock className="h-3 w-3 text-violet-400" />
                      <span>
                        Queued ({queuedPrompts.length})
                      </span>
                      {!isGenerating && (
                        <span className="text-amber-300/90">· Paused</span>
                      )}
                    </div>
                    <div className="flex items-center gap-2">
                      {!isGenerating && (
                        <button
                          type="button"
                          onClick={onRunNextQueuedPrompt}
                          className="inline-flex items-center gap-1 text-violet-300 hover:text-violet-200 font-medium transition"
                        >
                          <Play className="h-2.5 w-2.5" />
                          Run next
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={onClearQueuedPrompts}
                        className="text-zinc-500 hover:text-zinc-300 transition"
                      >
                        Clear
                      </button>
                    </div>
                  </div>
                  <div className="space-y-1 max-h-28 overflow-y-auto pr-0.5">
                    {queuedPrompts.map((item, idx) => (
                      <div
                        key={item.id}
                        className="group flex items-center gap-2 rounded-lg border border-zinc-800/70 bg-zinc-900/70 px-2 py-1 text-xs"
                      >
                        <span className="text-[10px] font-mono text-zinc-500 shrink-0 w-4 text-right">
                          {idx + 1}.
                        </span>
                        <span
                          title={item.text}
                          className="flex-1 min-w-0 truncate text-zinc-200"
                        >
                          {item.text}
                        </span>
                        {item.composeMode !== "chat" && (
                          <span
                            className={`text-[10px] uppercase tracking-wide font-semibold shrink-0 ${
                              item.composeMode === "agent"
                                ? "text-emerald-400"
                                : "text-violet-400"
                            }`}
                          >
                            {item.composeMode}
                          </span>
                        )}
                        <button
                          type="button"
                          title="Move back to composer to edit"
                          aria-label="Edit queued prompt"
                          onClick={() => onEditQueuedPrompt(item.id)}
                          className="p-0.5 rounded text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800 transition shrink-0"
                        >
                          <Pencil className="h-3 w-3" />
                        </button>
                        <button
                          type="button"
                          title="Remove from queue"
                          aria-label="Remove queued prompt"
                          onClick={() => onRemoveQueuedPrompt(item.id)}
                          className="p-0.5 rounded text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition shrink-0"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {/* Prompt Textarea */}
              <textarea
                rows={2}
                value={promptInput}
                onChange={(e) => onSetPromptInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    onSendPrompt();
                  }
                }}
                placeholder={
                  isGenerating
                    ? "Queue a follow-up prompt (Enter to queue)…"
                    : composeMode === "agent" && activeProject
                      ? `Ask Agent to inspect, edit, and run tools/skills in ${activeProject.name}…`
                      : composeMode === "plan" && activeProject
                        ? `Ask Symphony to inspect ${activeProject.name} and draft a plan…`
                        : inventory.installed.length === 0 && !canServeRemotely
                          ? "Install a GGUF model in Models or pair a peer in Network first…"
                          : inventory.installed.length === 0 && canServeRemotely
                            ? `Ask Symphony${activeProject ? ` about ${activeProject.name}` : ""} (via ${onlineInferencePeers[0].display_name})…`
                            : `Ask Symphony${activeProject ? ` about ${activeProject.name}` : ""}…`
                }
                className="w-full resize-none bg-transparent px-2 py-1 text-sm text-zinc-100 placeholder:text-zinc-500 focus:outline-none"
              />

              {/* Mobile Single-Row Compact Controls (< sm) */}
              <div className="flex sm:hidden items-center justify-between gap-2 pt-1.5 mt-1 border-t border-zinc-800/70">
                {inventory.installed.length === 0 && !canServeRemotely ? (
                  <div className="flex items-center gap-1.5 min-w-0">
                    <button
                      type="button"
                      onClick={() => onSetSection("models")}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-violet-400/30 bg-violet-500/15 text-violet-200 text-xs font-medium"
                    >
                      <Download className="h-3 w-3" />
                      Get Model
                    </button>
                    <button
                      type="button"
                      onClick={() => onSetSection("network")}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 text-zinc-200 text-xs font-medium"
                    >
                      <QrCode className="h-3 w-3" />
                      Pair
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    onClick={() => setMobileRuntimeSheetOpen(true)}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-xl border border-zinc-800 bg-zinc-950/90 text-xs text-zinc-200 min-w-0 max-w-[calc(100%-3.25rem)]"
                  >
                    {projects.length > 0 && (
                      <>
                        <span
                          className={`font-semibold shrink-0 ${modeAccentTextClass}`}
                        >
                          {modeDisplayLabel}
                        </span>
                        <span className="text-zinc-600 shrink-0">·</span>
                      </>
                    )}
                    <span
                      className={`h-1.5 w-1.5 rounded-full shrink-0 ${routeStatusDotClass}`}
                    />
                    <span className="truncate">
                      {routeShortLabel.replace(/^Auto · /, "")}
                    </span>
                    {showLocalModelControl && selectedLocalModel && (
                      <span className="text-zinc-400 font-mono truncate max-w-[85px] shrink-0">
                        · {selectedLocalModel.display_name}
                      </span>
                    )}
                    {thinkingLevel !== "auto" && (
                      <span className="text-violet-300 font-medium shrink-0">
                        · {thinkingLevel === "off" ? "No Think" : thinkingLevel}
                      </span>
                    )}
                    <ChevronDown className="h-3 w-3 text-zinc-400 shrink-0" />
                  </button>
                )}

                {isGenerating ? (
                  <div className="flex items-center gap-1.5 shrink-0">
                    {promptInput.trim() && (
                      <button
                        type="button"
                        onClick={onSendPrompt}
                        aria-label="Queue follow-up message"
                        title="Queue follow-up message"
                        className="h-8 px-2.5 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium inline-flex items-center gap-1 shrink-0 transition"
                      >
                        <Clock className="h-3.5 w-3.5" />
                        Queue
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={onStopGeneration}
                      aria-label="Stop generation"
                      className="h-8 w-8 rounded-xl bg-rose-600 hover:bg-rose-500 text-white flex items-center justify-center shrink-0 transition"
                    >
                      <Square className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    disabled={!promptInput.trim()}
                    onClick={onSendPrompt}
                    aria-label="Send message"
                    className="h-8 w-8 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white flex items-center justify-center shrink-0 transition"
                  >
                    <Send className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>

              {/* Desktop Unified Composer Controls Row (>= sm) */}
              <div className="hidden sm:flex flex-wrap items-center justify-between gap-2 pt-2 mt-1 border-t border-zinc-800/80">
                <div className="flex flex-wrap items-center gap-1.5">
                  {/* Chat / Plan / Agent Mode Toggle */}
                  {projects.length > 0 && (
                    <SegmentedControl
                      size="sm"
                      ariaLabel="Compose mode"
                      value={composeMode}
                      onChange={onSetComposeMode}
                      options={[
                        {
                          value: "chat",
                          label: "Chat",
                          title: "Plain chat without workspace tools",
                        },
                        {
                          value: "plan",
                          label: "Plan",
                          title:
                            "Inspect workspace with read-only tools & skills and draft a plan",
                        },
                        {
                          value: "agent",
                          label: "Agent",
                          title: "Autonomous workspace tools, skills & MCP",
                        },
                      ]}
                    />
                  )}

                  {/* Route Target Pill */}
                  <button
                    type="button"
                    onClick={() => {
                      onSetRoutePopoverOpen(!routePopoverOpen);
                      onSetModelPopoverOpen(false);
                    }}
                    className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border text-xs font-medium transition ${
                      routePopoverOpen
                        ? "border-violet-500/60 bg-violet-500/15 text-violet-100"
                        : "border-zinc-800 bg-zinc-900/90 hover:border-zinc-700 text-zinc-200"
                    }`}
                  >
                    <span
                      className={`h-1.5 w-1.5 rounded-full shrink-0 ${routeStatusDotClass}`}
                    />
                    <span className="truncate max-w-[150px]">
                      {routeShortLabel}
                    </span>
                    <ChevronDown className="h-3 w-3 text-zinc-400 shrink-0" />
                  </button>

                  {/* Local Model Pill */}
                  {showLocalModelControl && selectedLocalModel ? (
                    <button
                      type="button"
                      onClick={() => {
                        onSetModelPopoverOpen(!modelPopoverOpen);
                        onSetRoutePopoverOpen(false);
                      }}
                      className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border text-xs transition ${
                        modelPopoverOpen
                          ? "border-violet-500/60 bg-violet-500/15 text-violet-100"
                          : "border-zinc-800 bg-zinc-900/90 hover:border-zinc-700 text-zinc-300"
                      }`}
                    >
                      <span
                        className={`h-1.5 w-1.5 rounded-full shrink-0 ${
                          isLocalModelWarm ? "bg-emerald-400" : "bg-zinc-500"
                        }`}
                      />
                      <span className="truncate max-w-[150px] font-mono">
                        {selectedLocalModel.display_name}
                      </span>
                      {!isLocalModelWarm && (
                        <span className="text-[11px] text-amber-300">
                          Cold
                        </span>
                      )}
                      <ChevronDown className="h-3 w-3 text-zinc-400 shrink-0" />
                    </button>
                  ) : inventory.installed.length === 0 && !canServeRemotely ? (
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => onSetSection("models")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-violet-400/30 bg-violet-500/15 text-violet-200 text-xs font-medium hover:bg-violet-500/25 transition"
                      >
                        <Download className="h-3 w-3" />
                        Get Model
                      </button>
                      <button
                        type="button"
                        onClick={() => onSetSection("network")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 text-zinc-200 text-xs font-medium hover:bg-zinc-800 transition"
                      >
                        <QrCode className="h-3 w-3" />
                        Pair Peer
                      </button>
                    </div>
                  ) : null}

                  {/* Thinking Level Selector */}
                  <div
                    className="inline-flex items-center gap-1 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900/90 hover:border-zinc-700 text-xs text-zinc-300 transition"
                    title="Control model thinking/reasoning budget (Qwen 3.5/4, Gemma 4, etc.)"
                  >
                    <Brain
                      className={`h-3 w-3 shrink-0 ${
                        thinkingLevel === "off"
                          ? "text-zinc-500"
                          : thinkingLevel === "auto"
                            ? "text-zinc-400"
                            : "text-violet-400"
                      }`}
                    />
                    <select
                      aria-label="Thinking level"
                      value={thinkingLevel}
                      onChange={(e) =>
                        onSetThinkingLevel(e.target.value as ThinkingLevel)
                      }
                      className="bg-transparent text-xs text-zinc-200 focus:outline-none cursor-pointer pr-0.5"
                    >
                      <option value="auto" className="bg-zinc-900 text-zinc-200">
                        Think: Auto
                      </option>
                      <option value="off" className="bg-zinc-900 text-zinc-200">
                        Think: Off
                      </option>
                      <option value="low" className="bg-zinc-900 text-zinc-200">
                        Think: Low
                      </option>
                      <option value="medium" className="bg-zinc-900 text-zinc-200">
                        Think: Med
                      </option>
                      <option value="high" className="bg-zinc-900 text-zinc-200">
                        Think: High
                      </option>
                    </select>
                  </div>
                </div>

                <div className="flex items-center gap-2.5 shrink-0">
                  {lastRoutedLabel && (
                    <span className="hidden xl:inline text-[11px] font-mono text-zinc-500 truncate max-w-[190px]">
                      {lastRoutedLabel}
                    </span>
                  )}

                  {isGenerating ? (
                    <div className="flex items-center gap-1.5">
                      {promptInput.trim() && (
                        <button
                          type="button"
                          onClick={onSendPrompt}
                          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                        >
                          <Clock className="h-3.5 w-3.5" />
                          Queue
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={onStopGeneration}
                        className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-xl bg-rose-600 hover:bg-rose-500 text-white text-xs font-medium transition"
                      >
                        <Square className="h-3.5 w-3.5" />
                        Stop
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      disabled={!promptInput.trim()}
                      onClick={onSendPrompt}
                      className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition"
                    >
                      <Send className="h-3.5 w-3.5" />
                      Send
                    </button>
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* Mobile / Tablet Left Slide-Over Projects Drawer */}
      {mobileProjectsOpen && (
        <div
          className="lg:hidden fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex"
          onClick={() => onSetMobileProjectsOpen(false)}
        >
          <aside
            className="w-[84%] max-w-[320px] h-full bg-zinc-900 border-r border-zinc-800 flex flex-col justify-between p-4 safe-top safe-bottom shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex flex-col min-h-0 flex-1 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2.5 min-w-0">
                  <div className="h-8 w-8 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300 shrink-0">
                    <Radio className="h-4 w-4" />
                  </div>
                  <div className="min-w-0">
                    <div className="text-sm font-semibold text-zinc-100 leading-tight truncate">
                      Projects &amp; Chats
                    </div>
                    <div className="text-[11px] text-zinc-400 truncate">
                      mTLS Sync · {sessions.length} thread
                      {sessions.length === 1 ? "" : "s"}
                    </div>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => onSetMobileProjectsOpen(false)}
                  aria-label="Close projects drawer"
                  className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
                >
                  <X className="h-4 w-4" />
                </button>
              </div>

              {canCreateProjects && (
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={onSelectProjectFolder}
                    className="inline-flex items-center justify-center gap-1.5 px-2.5 py-2 rounded-xl border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/50 text-xs font-medium text-zinc-200 disabled:opacity-50 transition"
                  >
                    <FolderOpen className="h-3.5 w-3.5 text-violet-300" />
                    Folder
                  </button>
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={() =>
                      onSetProjectAddMode(
                        projectAddMode === "clone" ? "none" : "clone",
                      )
                    }
                    className={`inline-flex items-center justify-center gap-1.5 px-2.5 py-2 rounded-xl border text-xs font-medium disabled:opacity-50 transition ${
                      projectAddMode === "clone"
                        ? "bg-violet-600 border-violet-500 text-white"
                        : "border-zinc-800 bg-zinc-900/80 hover:border-violet-500/50 text-zinc-200"
                    }`}
                  >
                    <GitBranch className="h-3.5 w-3.5 text-violet-300" />
                    Clone Repo
                  </button>
                </div>
              )}

              {renderAddProjectForms()}

              <div className="overflow-y-auto flex-1 pr-0.5">
                {renderProjectsTree(true)}
              </div>
            </div>

            <div className="pt-3 mt-2 border-t border-zinc-800/80 flex items-center justify-between gap-2">
              {status.online_peers_count > 0 ? (
                <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-emerald-500/15 text-emerald-300 text-[11px] font-mono">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                  {status.online_peers_count} LAN peer
                  {status.online_peers_count > 1 ? "s" : ""}
                </span>
              ) : (
                <span className="text-[11px] font-mono text-zinc-500">
                  Local Mesh
                </span>
              )}

              <button
                type="button"
                onClick={() => {
                  onSetMobileProjectsOpen(false);
                  onSetSection("settings");
                }}
                className="md:hidden inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900 text-xs text-zinc-300 hover:text-zinc-100 transition"
              >
                <Settings className="h-3.5 w-3.5" />
                Settings
              </button>
            </div>
          </aside>
        </div>
      )}

      {/* Mobile Unified Runtime Bottom Sheet (< sm) */}
      {mobileRuntimeSheetOpen && (
        <div
          className="sm:hidden fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex flex-col justify-end"
          onClick={() => setMobileRuntimeSheetOpen(false)}
        >
          <div
            className="rounded-t-3xl border-t border-zinc-800 bg-zinc-900 px-4 pt-3 pb-6 safe-bottom shadow-2xl space-y-4 max-h-[85dvh] overflow-y-auto"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="w-10 h-1 rounded-full bg-zinc-700 mx-auto" />

            <div className="flex items-center justify-between">
              <span className="text-sm font-semibold text-zinc-100">
                Runtime &amp; Routing
              </span>
              <button
                type="button"
                onClick={() => setMobileRuntimeSheetOpen(false)}
                aria-label="Close runtime and routing sheet"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" />
              </button>
            </div>

            {projects.length > 0 && (
              <div className="space-y-1.5">
                <div className="text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                  Execution Mode
                </div>
                <div className="grid grid-cols-3 gap-1.5">
                  {(
                    [
                      { id: "chat", label: "Chat" },
                      { id: "plan", label: "Plan" },
                      { id: "agent", label: "Agent" },
                    ] as const
                  ).map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => onSetComposeMode(m.id)}
                      className={`py-2 rounded-xl border text-xs font-medium transition ${
                        composeMode === m.id
                          ? "bg-violet-500/25 border-violet-400/35 text-violet-200 font-semibold"
                          : "border-zinc-800 bg-zinc-950/60 text-zinc-400"
                      }`}
                    >
                      {m.label}
                    </button>
                  ))}
                </div>
              </div>
            )}

            <div className="space-y-1.5">
              <div className="text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                Thinking Level
              </div>
              <div className="grid grid-cols-5 gap-1">
                {(
                  [
                    { id: "auto", label: "Auto" },
                    { id: "off", label: "Off" },
                    { id: "low", label: "Low" },
                    { id: "medium", label: "Med" },
                    { id: "high", label: "High" },
                  ] as const
                ).map((lvl) => (
                  <button
                    key={lvl.id}
                    type="button"
                    onClick={() => onSetThinkingLevel(lvl.id)}
                    className={`py-2 rounded-xl border text-xs font-medium transition ${
                      thinkingLevel === lvl.id
                        ? "bg-violet-500/25 border-violet-400/35 text-violet-200 font-semibold"
                        : "border-zinc-800 bg-zinc-950/60 text-zinc-400"
                    }`}
                  >
                    {lvl.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-1.5">
              <div className="text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                Route Execution To
              </div>
              <div className="space-y-1">
                <button
                  type="button"
                  onClick={() => onSetTargetNodeId("auto")}
                  className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                    targetNodeId === "auto"
                      ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                      : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium flex items-center gap-1.5">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shrink-0" />
                      <span>Auto (Best Node)</span>
                    </div>
                    <div className="text-[11px] text-zinc-400 truncate">
                      {electedConductor
                        ? `Conductor: ${electedConductor.display_name}`
                        : "Local or fastest idle LAN peer"}
                    </div>
                  </div>
                  {targetNodeId === "auto" && (
                    <Check className="h-4 w-4 text-violet-300 shrink-0" />
                  )}
                </button>

                <button
                  type="button"
                  onClick={() => onSetTargetNodeId("local")}
                  className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                    targetNodeId === "local"
                      ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                      : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium flex items-center gap-1.5">
                      <span
                        className={`h-1.5 w-1.5 rounded-full shrink-0 ${
                          sup.state === "ready"
                            ? "bg-emerald-400"
                            : "bg-zinc-500"
                        }`}
                      />
                      <span className="truncate">
                        {status.display_name} (Local)
                      </span>
                    </div>
                    <div className="text-[11px] text-zinc-400 truncate">
                      {sup.loaded_model_name ||
                        selectedLocalModel?.display_name ||
                        "No local model loaded"}
                    </div>
                  </div>
                  {targetNodeId === "local" && (
                    <Check className="h-4 w-4 text-violet-300 shrink-0" />
                  )}
                </button>

                {onlineInferencePeers.map((peer) => (
                  <button
                    key={peer.node_id}
                    type="button"
                    onClick={() => onSetTargetNodeId(peer.node_id)}
                    className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                      targetNodeId === peer.node_id
                        ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                        : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="font-medium flex items-center gap-1.5">
                        <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 shrink-0" />
                        <span className="truncate">{peer.display_name}</span>
                      </div>
                      <div className="text-[11px] text-zinc-400 truncate font-mono">
                        {peer.manifest?.compute.loaded_model || "LAN Peer"}
                        {peer.manifest?.compute.bench_tok_per_sec
                          ? ` · ${peer.manifest.compute.bench_tok_per_sec.toFixed(0)} t/s`
                          : ""}
                      </div>
                    </div>
                    {targetNodeId === peer.node_id && (
                      <Check className="h-4 w-4 text-violet-300 shrink-0" />
                    )}
                  </button>
                ))}
              </div>
            </div>

            {showLocalModelControl && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="text-[11px] font-semibold uppercase tracking-wider text-zinc-400">
                    Local Model
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      setMobileRuntimeSheetOpen(false);
                      onSetSection("models");
                    }}
                    className="text-xs text-violet-300 hover:text-violet-200"
                  >
                    Manage →
                  </button>
                </div>

                <div className="space-y-1">
                  {inventory.installed.map((m) => {
                    const isSelected =
                      m.model_id === selectedLocalModel?.model_id;
                    const isWarm =
                      sup.state === "ready" &&
                      sup.loaded_model_id === m.model_id;
                    return (
                      <button
                        key={m.model_id}
                        type="button"
                        onClick={() => onSetSelectedModelId(m.model_id)}
                        className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                          isSelected
                            ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                            : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                        }`}
                      >
                        <div className="min-w-0">
                          <div className="font-medium truncate">
                            {m.display_name}
                          </div>
                          <div className="text-[11px] text-zinc-400 font-mono">
                            {m.quantization}
                            {isWarm ? ` · Warm (${sup.backend})` : ""}
                          </div>
                        </div>
                        {isWarm ? (
                          <CheckCircle2 className="h-4 w-4 text-emerald-400 shrink-0" />
                        ) : isSelected ? (
                          <Check className="h-4 w-4 text-violet-300 shrink-0" />
                        ) : null}
                      </button>
                    );
                  })}
                </div>

                {selectedLocalModel && !isLocalModelWarm && (
                  <button
                    type="button"
                    disabled={isModelBusy === selectedLocalModel.model_id}
                    onClick={() => {
                      onLoadModel(selectedLocalModel.model_id);
                      setMobileRuntimeSheetOpen(false);
                    }}
                    className="w-full mt-1 inline-flex items-center justify-center gap-1.5 px-3 py-2.5 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    {isModelBusy === selectedLocalModel.model_id ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <Play className="h-3.5 w-3.5" />
                    )}
                    Load {selectedLocalModel.display_name} Locally
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
