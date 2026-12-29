import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  AlertCircle,
  ArrowLeft,
  ArrowUpRight,
  CheckCircle2,
  ChevronDown,
  ChevronFirst,
  ChevronLast,
  FolderGit2,
  GitCommitHorizontal,
  Loader2,
  Pencil,
  Play,
  Plus,
  Square,
  Trash2,
  Wrench,
  XCircle,
  Zap,
} from "lucide-react";
import {
  cancelAutomationRun,
  createAutomation,
  deleteAutomation,
  listAutomationRuns,
  listAutomations,
  listChangeCheckpoints,
  recordErrorLog,
  runAutomationNow,
  subscribeAutomationEvents,
  toggleAutomation,
  updateAutomation,
} from "../api";
import {
  isAndroidHostedWorkspace,
  type Automation,
  AutomationRun,
  AutomationRunStatus,
  AutomationSchedule,
  ChangeCheckpoint,
  ChatAgentMode,
  InstalledModel,
  PairedPeerStatusView,
  RegisteredWorkspace,
  ThinkingLevel,
  TrustProfile,
  UpsertAutomationRequest,
} from "../types";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";
import { useToast } from "./ui/Toast";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { MarkdownContent } from "./MarkdownContent";
import { ChangeCheckpointsPanel } from "./ChangeCheckpointsPanel";
import {
  AutomationTreePanel,
  type AutomateFilter,
} from "./automate/AutomationTreePanel";
import {
  buildScheduleFromValues,
  describeSchedule,
  isoToLocalDateTimeInput,
  localDateTimeInputToIso,
  ScheduleBuilderCard,
  type ScheduleDraftValues,
  type ScheduleKind,
} from "./automate/ScheduleBuilderCard";

type EditorMode = "view" | "edit" | "create";

const AUTOMATE_RAIL_WIDTH_KEY = "symphony.automateRailWidth";
const AUTOMATE_RAIL_OPEN_KEY = "symphony.automateRailOpen";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

function clampRailWidth(width: number, containerWidth?: number): number {
  const dynamicMax =
    containerWidth && containerWidth > 0
      ? Math.max(
          RAIL_MIN_WIDTH,
          Math.min(RAIL_MAX_WIDTH, containerWidth - MAIN_COLUMN_MIN_WIDTH),
        )
      : RAIL_MAX_WIDTH;
  return Math.round(Math.max(RAIL_MIN_WIDTH, Math.min(dynamicMax, width)));
}

function readStoredRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(AUTOMATE_RAIL_WIDTH_KEY);
    if (raw === null) return RAIL_DEFAULT_WIDTH;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return RAIL_DEFAULT_WIDTH;
    return clampRailWidth(parsed);
  } catch {
    return RAIL_DEFAULT_WIDTH;
  }
}

function readStoredRailOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(AUTOMATE_RAIL_OPEN_KEY);
    if (raw === null) return true;
    return raw !== "false";
  } catch {
    return true;
  }
}

interface AutomateViewProps {
  daemonPort: number;
  workspaces: RegisteredWorkspace[];
  installedModels: InstalledModel[];
  pairedPeers: PairedPeerStatusView[];
  localNodeId: string;
  localDisplayName: string;
  isDeviceComputing?: boolean;
  isServingRemoteCompute?: boolean;
  hasMobileNavActivity?: boolean;
  onOpenMobileNav?: () => void;
  onSetSection?: (section: "orchestrate" | "mesh") => void;
  onOpenRunInOrchestrate: (goalId: string, workspaceId: string | null) => void;
  onSummaryChange?: (summary: {
    total: number;
    active: number;
    running: number;
  }) => void;
}

interface AutomationDraft {
  name: string;
  prompt: string;
  workspaceId: string;
  agentMode: ChatAgentMode;
  thinkingLevel: ThinkingLevel;
  modelId: string;
  ownerNodeId: string;
  scheduleKind: ScheduleKind;
  everyMinutes: number;
  startAtLocal: string;
  hour: number;
  minute: number;
  weekdays: number[];
  dayOfMonth: number;
  cronExpression: string;
  enabled: boolean;
  trustProfile: TrustProfile | "";
  approvalTimeoutSecs: string;
}

function formatTrustProfileLabel(profile: TrustProfile | "" | null | undefined): string {
  switch (profile) {
    case "strict":
      return "Strict";
    case "standard_dev":
      return "Standard Dev";
    case "trusted":
      return "Trusted";
    default:
      return "Inherit Workspace";
  }
}

function formatApprovalTimeoutLabel(secs: number | null | undefined): string {
  if (secs === null || secs === undefined) return "5 minutes (Default)";
  if (secs === 0) return "Auto-deny immediately";
  const mins = Math.round(secs / 60);
  return `${mins} ${mins === 1 ? "minute" : "minutes"}`;
}

function formatAgentModeLabel(
  mode: ChatAgentMode,
  androidHosted: boolean,
): string {
  switch (mode) {
    case "agent":
      return androidHosted ? "Agent · Files only" : "Agent · Full tools";
    case "plan":
      return "Plan · Read-only";
    case "chat":
      return "Chat · No tools";
  }
}

const STARTER_TEMPLATES: Array<{
  name: string;
  summary: string;
  prompt: string;
  agentMode: ChatAgentMode;
  schedule: AutomationSchedule;
}> = [
  {
    name: "Daily Repo Health Check",
    summary: "Daily at 09:00 · Agent",
    prompt:
      "Run the workspace test suite and linter, inspect any diagnostics or warnings, and summarize failures or regressions concisely.",
    agentMode: "agent",
    schedule: { kind: "daily", hour: 9, minute: 0 },
  },
  {
    name: "Weekly TODO & Quality Audit",
    summary: "Mon at 08:30 · Plan",
    prompt:
      "Scan the workspace for TODO/FIXME markers and recently modified complex files. Produce a prioritized cleanup checklist without modifying files.",
    agentMode: "plan",
    schedule: { kind: "weekly", weekdays: [1], hour: 8, minute: 30 },
  },
  {
    name: "Hourly Workspace Digest",
    summary: "Every hour · Chat",
    prompt:
      "Summarize the current state of this workspace, open changes, and suggested next steps in a brief bulleted status update.",
    agentMode: "chat",
    schedule: { kind: "interval", every_minutes: 60 },
  },
];

function createEmptyDraft(
  defaultWorkspaceId?: string | null,
  defaultOwnerNodeId?: string | null,
): AutomationDraft {
  return {
    name: "",
    prompt: "",
    workspaceId: defaultWorkspaceId ?? "",
    agentMode: "agent",
    thinkingLevel: "auto",
    modelId: "",
    ownerNodeId: defaultOwnerNodeId ?? "",
    scheduleKind: "daily",
    everyMinutes: 60,
    startAtLocal: "",
    hour: 9,
    minute: 0,
    weekdays: [1, 2, 3, 4, 5],
    dayOfMonth: 1,
    cronExpression: "0 9 * * 1-5",
    enabled: true,
    trustProfile: "",
    approvalTimeoutSecs: "",
  };
}

function draftFromAutomation(auto: Automation, localNodeId: string): AutomationDraft {
  const base = createEmptyDraft(auto.workspace_id, auto.owner_node_id || auto.target_node_id || localNodeId);
  base.name = auto.name;
  base.prompt = auto.prompt;
  base.workspaceId = auto.workspace_id ?? "";
  base.agentMode = auto.agent_mode || "agent";
  base.thinkingLevel = auto.thinking_level || "auto";
  base.modelId = auto.model_id ?? "";
  base.ownerNodeId = auto.owner_node_id || auto.target_node_id || localNodeId;
  base.enabled = auto.enabled;
  base.trustProfile = auto.trust_profile ?? "";
  base.approvalTimeoutSecs =
    auto.approval_timeout_secs === null || auto.approval_timeout_secs === undefined
      ? ""
      : String(auto.approval_timeout_secs);
  base.scheduleKind = auto.schedule.kind;
  base.startAtLocal = isoToLocalDateTimeInput(auto.schedule.start_at);

  if (auto.schedule.kind === "interval") {
    base.everyMinutes = auto.schedule.every_minutes;
  } else if (auto.schedule.kind === "daily") {
    base.hour = auto.schedule.hour;
    base.minute = auto.schedule.minute;
  } else if (auto.schedule.kind === "weekly") {
    base.weekdays = [...auto.schedule.weekdays];
    base.hour = auto.schedule.hour;
    base.minute = auto.schedule.minute;
  } else if (auto.schedule.kind === "monthly") {
    base.dayOfMonth = auto.schedule.day_of_month;
    base.hour = auto.schedule.hour;
    base.minute = auto.schedule.minute;
  } else if (auto.schedule.kind === "cron") {
    base.cronExpression = auto.schedule.expression;
  }
  return base;
}

function formatCountdown(iso: string | null, nowMs: number): string {
  if (!iso) return "Paused";
  const target = Date.parse(iso);
  if (Number.isNaN(target)) return "—";
  const diffSec = Math.round((target - nowMs) / 1000);
  if (diffSec <= 0) return "Due now";
  if (diffSec < 60) return `in ${diffSec}s`;
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `in ${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hrs < 24) return remMins > 0 ? `in ${hrs}h ${remMins}m` : `in ${hrs}h`;
  const days = Math.floor(hrs / 24);
  const remHrs = hrs % 24;
  return remHrs > 0 ? `in ${days}d ${remHrs}h` : `in ${days}d`;
}

function formatRelativeTime(iso: string | null, nowMs: number): string {
  if (!iso) return "Never";
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return "—";
  const diffSec = Math.max(0, Math.round((nowMs - ts) / 1000));
  if (diffSec < 45) return "Just now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  if (days < 7) return `${days}d ago`;
  return new Date(ts).toLocaleDateString();
}

function formatDuration(startedIso: string, endedIso: string | null, nowMs: number): string {
  const start = Date.parse(startedIso);
  const end = endedIso ? Date.parse(endedIso) : nowMs;
  if (Number.isNaN(start) || Number.isNaN(end)) return "—";
  const secs = Math.max(0, Math.round((end - start) / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  return `${mins}m ${rem}s`;
}

function runStatusMeta(status: AutomationRunStatus): {
  label: string;
  tone: "violet" | "emerald" | "rose" | "amber" | "neutral";
  dot: string;
} {
  switch (status) {
    case "running":
      return { label: "Running", tone: "violet", dot: "bg-violet-400" };
    case "succeeded":
      return { label: "Succeeded", tone: "emerald", dot: "bg-emerald-400" };
    case "failed":
      return { label: "Failed", tone: "rose", dot: "bg-rose-400" };
    case "cancelled":
      return { label: "Cancelled", tone: "amber", dot: "bg-amber-400" };
  }
}

export function AutomateView({
  daemonPort,
  workspaces,
  installedModels,
  pairedPeers,
  localNodeId,
  localDisplayName,
  isDeviceComputing = false,
  isServingRemoteCompute = false,
  hasMobileNavActivity = false,
  onOpenMobileNav,
  onSetSection,
  onOpenRunInOrchestrate,
  onSummaryChange,
}: AutomateViewProps) {
  const [automations, setAutomations] = useState<Automation[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [runs, setRuns] = useState<AutomationRun[]>([]);
  const [runCheckpoints, setRunCheckpoints] = useState<
    Record<string, ChangeCheckpoint[]>
  >({});
  const [openChangesRunId, setOpenChangesRunId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadingRuns, setLoadingRuns] = useState(false);
  const [busyKey, setBusyKey] = useState<string | null>(null);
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
    (err: unknown) => {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      if (message.trim()) {
        void recordErrorLog({
          level: "error",
          source: "ui::automate",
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

  // Filters & responsive drill-down
  const [searchQuery, setSearchQuery] = useState("");
  const [filter, setFilter] = useState<AutomateFilter>("all");
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const isMobileStudioViewport = useMediaQuery("(max-width: 1023px)");
  const [expandedRunIds, setExpandedRunIds] = useState<Record<string, boolean>>({});
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  // Desktop split studio rail state (collapsible + resizable)
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const [railOpen, setRailOpen] = useState<boolean>(readStoredRailOpen);
  const [railWidth, setRailWidth] = useState<number>(readStoredRailWidth);
  const [isResizingRail, setIsResizingRail] = useState(false);
  const railDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
  } | null>(null);

  const persistRailWidth = useCallback((width: number) => {
    try {
      window.localStorage.setItem(AUTOMATE_RAIL_WIDTH_KEY, String(width));
    } catch {
      // Ignore storage quota or sandbox errors
    }
  }, []);

  const toggleRailOpen = useCallback(() => {
    setRailOpen((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(AUTOMATE_RAIL_OPEN_KEY, String(next));
      } catch {
        // Ignore storage errors
      }
      return next;
    });
  }, []);

  useEffect(() => {
    function handleWindowResize() {
      if (window.innerWidth < 1024) return;
      const containerWidth = splitContainerRef.current?.clientWidth;
      if (!containerWidth) return;
      setRailWidth((prev) => clampRailWidth(prev, containerWidth));
    }
    window.addEventListener("resize", handleWindowResize);
    return () => window.removeEventListener("resize", handleWindowResize);
  }, []);

  const handleRailResizePointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      railDragRef.current = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startWidth: railWidth,
      };
      setIsResizingRail(true);
    },
    [railWidth],
  );

  const handleRailResizePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      const containerWidth = splitContainerRef.current?.clientWidth;
      const next = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerWidth,
      );
      setRailWidth(next);
    },
    [],
  );

  const finishRailResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const containerWidth = splitContainerRef.current?.clientWidth;
      const finalWidth = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerWidth,
      );
      setRailWidth(finalWidth);
      persistRailWidth(finalWidth);
      railDragRef.current = null;
      setIsResizingRail(false);
    },
    [persistRailWidth],
  );

  const handleRailResizeDoubleClick = useCallback(() => {
    const containerWidth = splitContainerRef.current?.clientWidth;
    const resetWidth = clampRailWidth(RAIL_DEFAULT_WIDTH, containerWidth);
    setRailWidth(resetWidth);
    persistRailWidth(resetWidth);
  }, [persistRailWidth]);

  const handleRailResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      let next: number | null = null;
      const containerWidth = splitContainerRef.current?.clientWidth;
      if (e.key === "ArrowLeft") {
        next = clampRailWidth(railWidth - RAIL_KEYBOARD_STEP, containerWidth);
      } else if (e.key === "ArrowRight") {
        next = clampRailWidth(railWidth + RAIL_KEYBOARD_STEP, containerWidth);
      } else if (e.key === "Home" || e.key === "0") {
        next = clampRailWidth(RAIL_DEFAULT_WIDTH, containerWidth);
      }
      if (next === null) return;
      e.preventDefault();
      setRailWidth(next);
      persistRailWidth(next);
    },
    [persistRailWidth, railWidth],
  );

  // Inline editor mode ("view" | "edit" | "create")
  const [editorMode, setEditorMode] = useState<EditorMode>("view");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState<AutomationDraft>(() => createEmptyDraft(workspaces[0]?.id));
  const isEditing = editorMode === "edit" || editorMode === "create";

  // Clock tick for live countdowns & running durations (paused while backgrounded)
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => {
      if (!document.hidden) setNowMs(Date.now());
    }, 5000);
    const onVis = () => {
      if (!document.hidden) setNowMs(Date.now());
    };
    document.addEventListener("visibilitychange", onVis);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, []);

  const workspaceMap = useMemo(() => {
    const map = new Map<string, RegisteredWorkspace>();
    for (const w of workspaces) map.set(w.id, w);
    return map;
  }, [workspaces]);

  const refreshAutomations = useCallback(async () => {
    try {
      const list = await listAutomations(daemonPort);
      setAutomations(list);
      onSummaryChange?.({
        total: list.length,
        active: list.filter((a) => a.enabled).length,
        running: list.filter((a) => a.is_running).length,
      });
      setSelectedId((prev) => {
        if (prev && list.some((a) => a.id === prev)) return prev;
        return list[0]?.id ?? null;
      });
    } catch (err) {
      reportError(err);
    } finally {
      setLoading(false);
    }
  }, [daemonPort, onSummaryChange, reportError]);

  const refreshRunCheckpoints = useCallback(
    async (runList: AutomationRun[]) => {
      const candidates = runList.filter((r) => r.tool_calls_count > 0 || r.goal_id);
      if (candidates.length === 0) {
        setRunCheckpoints({});
        return;
      }
      const entries = await Promise.all(
        candidates.slice(0, 20).map(async (run) => {
          try {
            const cps = await listChangeCheckpoints(daemonPort, {
              runId: run.id,
            });
            return [run.id, cps] as const;
          } catch {
            return [run.id, [] as ChangeCheckpoint[]] as const;
          }
        }),
      );
      const next: Record<string, ChangeCheckpoint[]> = {};
      for (const [id, cps] of entries) {
        if (cps.length > 0) next[id] = cps;
      }
      setRunCheckpoints(next);
    },
    [daemonPort],
  );

  const refreshRuns = useCallback(
    async (automationId: string | null) => {
      if (!automationId) {
        setRuns([]);
        setRunCheckpoints({});
        setOpenChangesRunId(null);
        return;
      }
      setLoadingRuns(true);
      try {
        const list = await listAutomationRuns(daemonPort, automationId, 40);
        setRuns(list);
        void refreshRunCheckpoints(list);
      } catch (err) {
        reportError(err);
      } finally {
        setLoadingRuns(false);
      }
    },
    [daemonPort, refreshRunCheckpoints, reportError],
  );

  useEffect(() => {
    void refreshAutomations();
  }, [refreshAutomations]);

  useEffect(() => {
    void refreshRuns(selectedId);
  }, [selectedId, refreshRuns]);

  // Live subscription to daemon automation events + lightweight fallback poll
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let active = true;
    void subscribeAutomationEvents((evt) => {
      if (!active) return;
      void refreshAutomations();
      if ("automation_id" in evt && evt.automation_id === selectedId) {
        void refreshRuns(selectedId);
      }
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    });

    const poll = window.setInterval(() => {
      if (document.hidden) return;
      void refreshAutomations();
      if (selectedId) void refreshRuns(selectedId);
    }, 15000);

    const onVis = () => {
      if (!document.hidden) {
        void refreshAutomations();
        if (selectedId) void refreshRuns(selectedId);
      }
    };
    document.addEventListener("visibilitychange", onVis);

    return () => {
      active = false;
      if (unlisten) unlisten();
      window.clearInterval(poll);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, [refreshAutomations, refreshRuns, selectedId]);

  // Escape / Android Back exits inline edit/create mode
  useAndroidBackHandler(
    isEditing && busyKey !== "save",
    () => {
      setEditorMode("view");
      setEditingId(null);
    },
    BACK_PRIORITY.INLINE_EDITOR,
  );

  useAndroidBackHandler(
    isMobileStudioViewport && mobileDetailOpen && !isEditing,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  useEffect(() => {
    if (!isEditing) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && busyKey !== "save") {
        setEditorMode("view");
        setEditingId(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busyKey, isEditing]);

  const selectedAutomation = useMemo(
    () => automations.find((a) => a.id === selectedId) ?? null,
    [automations, selectedId],
  );

  const activeCount = useMemo(
    () => automations.filter((a) => a.enabled).length,
    [automations],
  );
  const runningCount = useMemo(
    () => automations.filter((a) => a.is_running).length,
    [automations],
  );
  const nextUpcoming = useMemo(() => {
    let earliest: { auto: Automation; ts: number } | null = null;
    for (const a of automations) {
      if (!a.enabled || !a.next_run_at) continue;
      const ts = Date.parse(a.next_run_at);
      if (Number.isNaN(ts)) continue;
      if (!earliest || ts < earliest.ts) {
        earliest = { auto: a, ts };
      }
    }
    return earliest;
  }, [automations]);

  const resolveOwner = useCallback(
    (ownerNodeId?: string | null) => {
      const resolvedId = (ownerNodeId || "").trim() || localNodeId;
      if (!resolvedId || resolvedId === localNodeId) {
        return {
          nodeId: localNodeId,
          displayName: localDisplayName,
          isLocal: true,
          isOnline: true,
        };
      }
      const peer = pairedPeers.find((p) => p.node_id === resolvedId);
      return {
        nodeId: resolvedId,
        displayName: peer?.display_name ?? resolvedId,
        isLocal: false,
        isOnline: Boolean(peer?.online),
      };
    },
    [localDisplayName, localNodeId, pairedPeers],
  );

  const openCreateMode = (
    preset?: (typeof STARTER_TEMPLATES)[number],
    workspaceIdOverride?: string | null,
  ) => {
    setError(null);
    setConfirmDeleteId(null);
    setEditingId(null);
    const chosenWs =
      workspaceIdOverride === ""
        ? undefined
        : workspaceIdOverride
          ? workspaces.find((w) => w.id === workspaceIdOverride)
          : workspaces[0];
    const defaultWsId =
      workspaceIdOverride === "" ? "" : (chosenWs?.id ?? "");
    const defaultOwner = chosenWs?.owner_node_id || localNodeId;
    const next = createEmptyDraft(defaultWsId, defaultOwner);
    if (isAndroidHostedWorkspace(chosenWs) && next.agentMode === "agent") {
      next.agentMode = "plan";
    }
    if (preset) {
      next.name = preset.name;
      next.prompt = preset.prompt;
      next.agentMode =
        isAndroidHostedWorkspace(chosenWs) && preset.agentMode === "agent"
          ? "plan"
          : preset.agentMode;
      next.scheduleKind = preset.schedule.kind;
      next.startAtLocal = isoToLocalDateTimeInput(preset.schedule.start_at);
      if (preset.schedule.kind === "interval") {
        next.everyMinutes = preset.schedule.every_minutes;
      } else if (preset.schedule.kind === "daily") {
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "weekly") {
        next.weekdays = [...preset.schedule.weekdays];
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "monthly") {
        next.dayOfMonth = preset.schedule.day_of_month;
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "cron") {
        next.cronExpression = preset.schedule.expression;
      }
    }
    setDraft(next);
    setEditorMode("create");
    setMobileDetailOpen(true);
  };

  const applyStarterTemplate = (preset: (typeof STARTER_TEMPLATES)[number]) => {
    const chosenWs = workspaces.find((w) => w.id === draft.workspaceId);
    setDraft((prev) => {
      const next: AutomationDraft = {
        ...prev,
        name: preset.name,
        prompt: preset.prompt,
        agentMode:
          isAndroidHostedWorkspace(chosenWs) && preset.agentMode === "agent"
            ? "plan"
            : preset.agentMode,
        scheduleKind: preset.schedule.kind,
        startAtLocal: isoToLocalDateTimeInput(preset.schedule.start_at),
      };
      if (preset.schedule.kind === "interval") {
        next.everyMinutes = preset.schedule.every_minutes;
      } else if (preset.schedule.kind === "daily") {
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "weekly") {
        next.weekdays = [...preset.schedule.weekdays];
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "monthly") {
        next.dayOfMonth = preset.schedule.day_of_month;
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "cron") {
        next.cronExpression = preset.schedule.expression;
      }
      return next;
    });
  };

  const openEditMode = (auto: Automation) => {
    setError(null);
    setConfirmDeleteId(null);
    setEditingId(auto.id);
    setDraft(draftFromAutomation(auto, localNodeId));
    setEditorMode("edit");
  };

  const cancelEditing = () => {
    setError(null);
    setEditingId(null);
    setEditorMode("view");
    if (automations.length === 0) {
      setMobileDetailOpen(false);
    }
  };

  const handleSaveDraft = async (e?: React.FormEvent) => {
    e?.preventDefault();
    setError(null);
    setNotice(null);

    if (!draft.name.trim()) {
      setError("Please give this automation a name.");
      return;
    }
    if (!draft.prompt.trim()) {
      setError("Please provide a prompt for the automation.");
      return;
    }
    if (
      draft.startAtLocal.trim() &&
      !localDateTimeInputToIso(draft.startAtLocal)
    ) {
      setError("Please enter a valid start date and time.");
      return;
    }
    if (draft.scheduleKind === "weekly" && draft.weekdays.length === 0) {
      setError("Select at least one weekday for a weekly schedule.");
      return;
    }
    if (draft.scheduleKind === "cron" && draft.cronExpression.trim().split(/\s+/).length !== 5) {
      setError("Cron expression must have 5 fields (minute hour day-of-month month day-of-week).");
      return;
    }

    const ownerNodeId = draft.ownerNodeId.trim() || localNodeId;
    const payload: UpsertAutomationRequest = {
      name: draft.name.trim(),
      prompt: draft.prompt.trim(),
      workspace_id: draft.workspaceId || null,
      agent_mode: draft.agentMode,
      thinking_level: draft.thinkingLevel,
      model_id: draft.modelId || null,
      owner_node_id: ownerNodeId,
      target_node_id: ownerNodeId,
      schedule: buildScheduleFromValues(draft),
      enabled: draft.enabled,
      trust_profile:
        draft.agentMode === "agent" && draft.trustProfile
          ? draft.trustProfile
          : null,
      approval_timeout_secs:
        draft.agentMode === "agent" && draft.approvalTimeoutSecs !== ""
          ? Number(draft.approvalTimeoutSecs)
          : null,
    };

    setBusyKey("save");
    try {
      const saved = editingId
        ? await updateAutomation(daemonPort, editingId, payload)
        : await createAutomation(daemonPort, payload);
      setEditorMode("view");
      setEditingId(null);
      setSelectedId(saved.id);
      setMobileDetailOpen(true);
      setNotice(
        editingId
          ? `Updated "${saved.name}".`
          : `Created "${saved.name}".`,
      );
      await refreshAutomations();
      await refreshRuns(saved.id);
    } catch (err) {
      reportError(err);
    } finally {
      setBusyKey(null);
    }
  };

  const handleToggle = async (auto: Automation) => {
    setError(null);
    setBusyKey(`toggle:${auto.id}`);
    try {
      const updated = await toggleAutomation(daemonPort, auto.id, !auto.enabled);
      setAutomations((prev) =>
        prev.map((item) => (item.id === updated.id ? updated : item)),
      );
      await refreshAutomations();
    } catch (err) {
      reportError(err);
    } finally {
      setBusyKey(null);
    }
  };

  const handleRunNow = async (auto: Automation) => {
    setError(null);
    setNotice(null);
    setBusyKey(`run:${auto.id}`);
    try {
      await runAutomationNow(daemonPort, auto.id);
      setNotice(`Started "${auto.name}". A dedicated Orchestrate thread has been created.`);
      await refreshAutomations();
      if (selectedId === auto.id) {
        await refreshRuns(auto.id);
      }
    } catch (err) {
      reportError(err);
    } finally {
      setBusyKey(null);
    }
  };

  const handleCancelRun = async (auto: Automation) => {
    setError(null);
    setBusyKey(`cancel:${auto.id}`);
    try {
      await cancelAutomationRun(daemonPort, auto.id);
      setNotice(`Requested cancellation for "${auto.name}".`);
      await refreshAutomations();
      if (selectedId === auto.id) {
        await refreshRuns(auto.id);
      }
    } catch (err) {
      reportError(err);
    } finally {
      setBusyKey(null);
    }
  };

  const handleDelete = async (auto: Automation) => {
    setError(null);
    setBusyKey(`delete:${auto.id}`);
    try {
      await deleteAutomation(daemonPort, auto.id);
      setConfirmDeleteId(null);
      setMobileDetailOpen(false);
      setNotice(`Deleted "${auto.name}". Existing Orchestrate threads were kept.`);
      await refreshAutomations();
    } catch (err) {
      reportError(err);
    } finally {
      setBusyKey(null);
    }
  };

  const toggleWeekday = (day: number) => {
    setDraft((prev) => {
      const exists = prev.weekdays.includes(day);
      const next = exists
        ? prev.weekdays.filter((d) => d !== day)
        : [...prev.weekdays, day].sort((a, b) => a - b);
      return { ...prev, weekdays: next };
    });
  };

  const updateScheduleDraft = (patch: Partial<ScheduleDraftValues>) => {
    setDraft((prev) => ({ ...prev, ...patch }));
  };

  const selectedWorkspace = selectedAutomation?.workspace_id
    ? (workspaceMap.get(selectedAutomation.workspace_id) ?? null)
    : null;
  const activeWorkspace = isEditing
    ? draft.workspaceId
      ? (workspaceMap.get(draft.workspaceId) ?? null)
      : null
    : selectedWorkspace;
  const activeIsAndroidWorkspace = isAndroidHostedWorkspace(activeWorkspace);
  const selectedOwner = selectedAutomation
    ? resolveOwner(
        selectedAutomation.owner_node_id || selectedAutomation.target_node_id,
      )
    : null;
  const draftOwnerModels = useMemo(() => {
    const ownerId = (draft.ownerNodeId || "").trim() || localNodeId;
    const options: Array<{ model_id: string; label: string }> = [];
    const seen = new Set<string>();
    if (!ownerId || ownerId === localNodeId) {
      for (const m of installedModels) {
        if (seen.has(m.model_id)) continue;
        seen.add(m.model_id);
        options.push({
          model_id: m.model_id,
          label: `${m.display_name} (${m.quantization})`,
        });
      }
    } else {
      const peer = pairedPeers.find((p) => p.node_id === ownerId);
      if (peer) {
        for (const m of peer.cached_models) {
          if (seen.has(m.model_id)) continue;
          seen.add(m.model_id);
          options.push({
            model_id: m.model_id,
            label: `${m.display_name} (${m.quantization})`,
          });
        }
        const loaded = peer.manifest?.compute.loaded_model;
        if (loaded && !seen.has(loaded)) {
          seen.add(loaded);
          options.push({ model_id: loaded, label: loaded });
        }
      }
    }
    if (draft.modelId && !seen.has(draft.modelId)) {
      options.push({
        model_id: draft.modelId,
        label: `${draft.modelId} (saved)`,
      });
    }
    return options;
  }, [draft.ownerNodeId, draft.modelId, localNodeId, installedModels, pairedPeers]);

  const selectedModelLabel = useMemo(() => {
    if (!selectedAutomation?.model_id) return "Loaded model";
    const ownerId =
      (selectedAutomation.owner_node_id || selectedAutomation.target_node_id || "").trim() ||
      localNodeId;
    if (!ownerId || ownerId === localNodeId) {
      const found = installedModels.find(
        (m) => m.model_id === selectedAutomation.model_id,
      );
      if (found) return `${found.display_name} (${found.quantization})`;
    } else {
      const peer = pairedPeers.find((p) => p.node_id === ownerId);
      const found = peer?.cached_models.find(
        (m) => m.model_id === selectedAutomation.model_id,
      );
      if (found) return `${found.display_name} (${found.quantization})`;
    }
    const fallback = installedModels.find(
      (m) => m.model_id === selectedAutomation.model_id,
    );
    return fallback
      ? `${fallback.display_name} (${fallback.quantization})`
      : selectedAutomation.model_id;
  }, [installedModels, pairedPeers, localNodeId, selectedAutomation]);

  const mobileListSubtitle = useMemo(() => {
    const parts: string[] = [`${activeCount}/${automations.length} armed`];
    if (runningCount > 0) {
      parts.push(`${runningCount} running`);
    } else if (nextUpcoming) {
      parts.push(`Next ${formatCountdown(nextUpcoming.auto.next_run_at, nowMs)}`);
    }
    return parts.join(" · ");
  }, [activeCount, automations.length, nextUpcoming, nowMs, runningCount]);

  const handleRefreshAll = useCallback(() => {
    void refreshAutomations();
    if (selectedId) void refreshRuns(selectedId);
  }, [refreshAutomations, refreshRuns, selectedId]);

  const renderTree = (variant: "desktop" | "mobile") => (
    <AutomationTreePanel
      variant={variant}
      automations={automations}
      workspaces={workspaces}
      selectedId={editorMode === "create" ? null : selectedId}
      isCreating={editorMode === "create"}
      filter={filter}
      searchQuery={searchQuery}
      nowMs={nowMs}
      loading={loading}
      busyKey={busyKey}
      activeCount={activeCount}
      runningCount={runningCount}
      nextUpcoming={nextUpcoming}
      describeSchedule={describeSchedule}
      formatCountdown={formatCountdown}
      runStatusTone={(st) => runStatusMeta(st).tone}
      onSetFilter={setFilter}
      onSetSearchQuery={setSearchQuery}
      onSelectAutomation={(auto) => {
        setSelectedId(auto.id);
        setEditorMode("view");
        setEditingId(null);
        setConfirmDeleteId(null);
        if (variant === "mobile") {
          setMobileDetailOpen(true);
        }
      }}
      onToggleAutomation={(auto) => void handleToggle(auto)}
      onCreateAutomation={(wsId) => openCreateMode(undefined, wsId)}
      onRefresh={handleRefreshAll}
    />
  );

  const renderComputePill = () =>
    isDeviceComputing ? (
      <button
        type="button"
        onClick={() =>
          onSetSection?.(isServingRemoteCompute ? "mesh" : "orchestrate")
        }
        className={`md:hidden inline-flex items-center gap-1.5 px-2 py-1 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
          isServingRemoteCompute
            ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
            : "border-emerald-400/40 bg-emerald-500/20 text-emerald-200"
        }`}
      >
        <StatusDot
          tone={isServingRemoteCompute ? "violet" : "emerald"}
          pulse
        />
        {isServingRemoteCompute ? "Serving" : "Computing"}
      </button>
    ) : null;

  const renderHeaderStatusPill = () => {
    if (editorMode === "create") {
      return <StatusPill tone="neutral">Draft</StatusPill>;
    }
    if (editorMode === "edit") {
      return <StatusPill tone="neutral">Editing</StatusPill>;
    }
    if (!selectedAutomation) return null;
    if (selectedAutomation.is_running) {
      return (
        <StatusPill tone="violet" pulse dotColor="bg-violet-400">
          Running
        </StatusPill>
      );
    }
    if (selectedAutomation.enabled) {
      return (
        <StatusPill tone="emerald" dotColor="bg-emerald-400">
          Armed
        </StatusPill>
      );
    }
    return <StatusPill tone="neutral">Paused</StatusPill>;
  };

  const renderSettingRow = (
    label: string,
    detailContent: React.ReactNode,
    editContent: React.ReactNode,
    htmlFor?: string,
  ) => (
    <div className="px-4 py-3 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-1.5 sm:gap-4 min-h-[46px]">
      {htmlFor && isEditing ? (
        <label htmlFor={htmlFor} className="text-xs text-zinc-400 shrink-0">
          {label}
        </label>
      ) : (
        <span className="text-xs text-zinc-400 shrink-0">{label}</span>
      )}
      <div className="w-full sm:w-auto sm:flex sm:justify-end sm:min-w-0 sm:flex-1 sm:max-w-xs">
        {isEditing ? editContent : detailContent}
      </div>
    </div>
  );

  const activeAgentMode: ChatAgentMode = isEditing
    ? draft.agentMode
    : (selectedAutomation?.agent_mode ?? "agent");
  const showDesktopRail = railOpen && automations.length > 0;
  const selectInputClass =
    "w-full h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30";

  return (
    <section className="flex-1 flex flex-col min-h-0">
      {!loading && automations.length === 0 && editorMode !== "create" ? (
        <div className="flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
          {/* Mobile Header (Empty State) */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0 flex-1">
              <button
                type="button"
                onClick={() => onOpenMobileNav?.()}
                aria-label="Back to menu"
                className="md:hidden relative h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
              >
                <ArrowLeft className="h-5 w-5" aria-hidden="true" />
                {hasMobileNavActivity && (
                  <span className="absolute top-2 right-2 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
                )}
              </button>
              <div className="min-w-0 flex-1">
                <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                  Automate
                </div>
                <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                  0 automations
                </div>
              </div>
            </div>
            <div className="flex items-center gap-1.5 shrink-0">
              {renderComputePill()}
              <button
                type="button"
                onClick={() => openCreateMode()}
                className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                <span>New</span>
              </button>
            </div>
          </header>

          {/* Desktop Quiet Header (Empty State) */}
          <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
            <span className="text-sm font-semibold text-zinc-100">Automate</span>
            <button
              type="button"
              onClick={() => openCreateMode()}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              New Automation
            </button>
          </header>

          {/* Centered Empty State */}
          <div className="flex-1 overflow-y-auto px-4 py-8 flex flex-col items-center justify-center text-center">
            <div className="max-w-3xl w-full space-y-5">
              <div className="mx-auto h-11 w-11 rounded-2xl border border-violet-500/35 bg-violet-500/15 flex items-center justify-center text-violet-300">
                <Zap className="h-5 w-5" aria-hidden="true" />
              </div>
              <div className="space-y-1.5 max-w-md mx-auto">
                <h3 className="text-base font-semibold tracking-tight text-zinc-100">
                  No automations yet
                </h3>
                <p className="text-xs text-zinc-400 leading-relaxed">
                  Schedule recurring local agent runs across your Symphony workspaces. Every execution opens an inspectable thread in Orchestrate.
                </p>
              </div>

              <div className="grid gap-2.5 sm:grid-cols-3 text-left max-w-3xl mx-auto">
                {STARTER_TEMPLATES.map((tpl) => (
                  <button
                    key={tpl.name}
                    type="button"
                    onClick={() => openCreateMode(tpl)}
                    className="group rounded-xl border border-zinc-800 bg-zinc-900/50 hover:border-violet-500/45 hover:bg-zinc-900/80 p-3.5 text-left transition space-y-1.5"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-zinc-100 group-hover:text-violet-200 transition truncate">
                        {tpl.name}
                      </span>
                      <Plus
                        className="h-3.5 w-3.5 text-zinc-500 group-hover:text-violet-300 shrink-0"
                        aria-hidden="true"
                      />
                    </div>
                    <p className="text-[0.6875rem] font-mono text-zinc-500">
                      {tpl.summary}
                    </p>
                    <p className="text-[0.6875rem] text-zinc-400 line-clamp-2 leading-relaxed">
                      {tpl.prompt}
                    </p>
                  </button>
                ))}
              </div>
            </div>
          </div>
        </div>
      ) : (
        <div
          ref={splitContainerRef}
          className={`flex-1 flex min-h-0 overflow-hidden bg-zinc-950 ${
            isResizingRail ? "select-none cursor-col-resize" : ""
          }`}
        >
          {/* Desktop Resizable Project-Grouped Automation Rail */}
          {showDesktopRail && (
            <>
              <aside
                style={{ width: `${railWidth}px` }}
                className="hidden lg:flex shrink-0 bg-zinc-900/35 flex-col min-w-0 min-h-0"
              >
                {renderTree("desktop")}
              </aside>
              <div
                role="separator"
                aria-orientation="vertical"
                aria-label="Resize automations panel"
                aria-valuemin={RAIL_MIN_WIDTH}
                aria-valuemax={RAIL_MAX_WIDTH}
                aria-valuenow={railWidth}
                tabIndex={0}
                title="Drag to resize · Double-click to reset"
                onPointerDown={handleRailResizePointerDown}
                onPointerMove={handleRailResizePointerMove}
                onPointerUp={finishRailResize}
                onPointerCancel={finishRailResize}
                onDoubleClick={handleRailResizeDoubleClick}
                onKeyDown={handleRailResizeKeyDown}
                className="hidden lg:flex relative w-px shrink-0 bg-zinc-800/80 cursor-col-resize group focus:outline-none z-10"
              >
                <span
                  aria-hidden="true"
                  className="absolute inset-y-0 -left-1 -right-1"
                />
                <span
                  aria-hidden="true"
                  className={`pointer-events-none absolute inset-y-0 left-1/2 -translate-x-1/2 transition-all duration-150 ${
                    isResizingRail
                      ? "w-0.5 bg-violet-500"
                      : "w-px bg-transparent group-hover:w-0.5 group-hover:bg-violet-500/70 group-focus-visible:w-0.5 group-focus-visible:bg-violet-500"
                  }`}
                />
              </div>
            </>
          )}

          {/* Mobile / Tablet Page 1: Full-Screen Automation Tree */}
          {!mobileDetailOpen && editorMode !== "create" && (
            <div className="lg:hidden flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
              <header className="safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
                <div className="flex items-center gap-2.5 min-w-0 flex-1">
                  <button
                    type="button"
                    onClick={() => onOpenMobileNav?.()}
                    aria-label="Back to menu"
                    className="md:hidden relative h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
                  >
                    <ArrowLeft className="h-5 w-5" aria-hidden="true" />
                    {hasMobileNavActivity && (
                      <span className="absolute top-2 right-2 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
                    )}
                  </button>
                  <div className="min-w-0 flex-1">
                    <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                      Automate
                    </div>
                    <div className="text-[0.6875rem] font-mono tabular-nums text-zinc-400 truncate leading-tight mt-0.5">
                      {mobileListSubtitle}
                    </div>
                  </div>
                </div>

                <div className="flex items-center gap-1.5 shrink-0">
                  {renderComputePill()}
                </div>
              </header>

              {renderTree("mobile")}
            </div>
          )}

          {/* Main Detail / Inline Editor Column */}
          <div
            className={`${
              mobileDetailOpen || editorMode === "create"
                ? "flex"
                : "hidden lg:flex"
            } flex-1 flex-col min-w-0 min-h-0 bg-zinc-950 ${
              isResizingRail ? "pointer-events-none" : ""
            }`}
          >
            {/* Mobile / Tablet Navigation-Only Header (No Run / Edit buttons) */}
            {(selectedAutomation || editorMode === "create") && (
              <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3.5 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2.5 shrink-0">
                <div className="flex items-center gap-2.5 min-w-0 flex-1">
                  <button
                    type="button"
                    onClick={() => {
                      if (isEditing) {
                        cancelEditing();
                      } else {
                        setMobileDetailOpen(false);
                      }
                    }}
                    aria-label={
                      isEditing ? "Cancel editing" : "Back to automations"
                    }
                    className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
                  >
                    <ArrowLeft className="h-5 w-5" aria-hidden="true" />
                  </button>
                  <span className="text-sm font-semibold text-zinc-100 truncate">
                    {editorMode === "create"
                      ? "New Automation"
                      : (selectedAutomation?.name ?? "Automate")}
                  </span>
                </div>

                <div className="flex items-center gap-1.5 shrink-0">
                  {renderHeaderStatusPill()}
                </div>
              </header>
            )}

            {/* Desktop Navigation-Only Single-Line Header (No Run / Edit buttons) */}
            <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
              <div className="flex items-center gap-2.5 min-w-0">
                {automations.length > 0 && (
                  <button
                    type="button"
                    onClick={toggleRailOpen}
                    className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center transition shrink-0"
                    title={
                      railOpen
                        ? "Hide automations rail"
                        : "Show automations rail"
                    }
                    aria-label={
                      railOpen
                        ? "Hide automations rail"
                        : "Show automations rail"
                    }
                  >
                    {railOpen ? (
                      <ChevronFirst
                        className="h-3.5 w-3.5"
                        aria-hidden="true"
                      />
                    ) : (
                      <ChevronLast
                        className="h-3.5 w-3.5"
                        aria-hidden="true"
                      />
                    )}
                  </button>
                )}

                {editorMode !== "create" && selectedWorkspace && (
                  <>
                    <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                      <FolderGit2
                        className="h-3.5 w-3.5 text-violet-400"
                        aria-hidden="true"
                      />
                      <span>{selectedWorkspace.name}</span>
                    </span>
                    <span className="text-zinc-600 text-xs">/</span>
                  </>
                )}

                <span className="text-sm font-semibold text-zinc-100 truncate">
                  {editorMode === "create"
                    ? "New Automation"
                    : selectedAutomation
                      ? selectedAutomation.name
                      : "Automate"}
                </span>
              </div>

              <div className="flex items-center gap-2 shrink-0">
                {!railOpen && automations.length > 0 && !isEditing && (
                  <button
                    type="button"
                    onClick={() => openCreateMode()}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    New
                  </button>
                )}
                {renderHeaderStatusPill()}
              </div>
            </header>

            {/* Shared-Skeleton Detail & Inline Editor Canvas */}
            <div className="flex-1 overflow-y-auto min-h-0 px-4 sm:px-6 py-5 safe-bottom">
              {editorMode === "create" ||
              (selectedAutomation && selectedOwner) ? (
                <form
                  id="automation-editor-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (isEditing) {
                      void handleSaveDraft();
                    }
                  }}
                  className="max-w-3xl mx-auto space-y-5 pb-4"
                >
                  {/* Starter Templates (Create mode only) */}
                  {editorMode === "create" && (
                    <div className="space-y-2">
                      <div className="text-xs font-medium text-zinc-400 px-0.5">
                        Start from a template
                      </div>
                      <div className="flex sm:grid sm:grid-cols-3 gap-2.5 overflow-x-auto no-scrollbar pb-1 sm:pb-0">
                        {STARTER_TEMPLATES.map((tpl) => (
                          <button
                            key={tpl.name}
                            type="button"
                            onClick={() => applyStarterTemplate(tpl)}
                            className="group w-56 sm:w-auto shrink-0 rounded-xl border border-zinc-800 bg-zinc-900/50 hover:border-violet-500/45 hover:bg-zinc-900/80 p-3.5 text-left transition space-y-1"
                          >
                            <div className="text-xs font-semibold text-zinc-100 group-hover:text-violet-200 transition truncate">
                              {tpl.name}
                            </div>
                            <div className="text-[0.6875rem] font-mono text-zinc-500">
                              {tpl.summary}
                            </div>
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* 1. Unboxed Hero / Identity + Inline Actions (Shared Geometry) */}
                  <div className="space-y-3">
                    <div className="flex flex-col sm:flex-row sm:items-start sm:justify-between gap-3 sm:gap-4">
                      <div className="min-w-0 flex-1 space-y-1.5">
                        {/* Workspace Eyebrow Slot */}
                        <div className="h-7 flex items-center">
                          {isEditing ? (
                            <>
                              <label
                                htmlFor="automation-workspace"
                                className="sr-only"
                              >
                                Workspace
                              </label>
                              <select
                                id="automation-workspace"
                                value={draft.workspaceId}
                                onChange={(e) => {
                                  const nextWsId = e.target.value;
                                  const nextWs = workspaces.find(
                                    (w) => w.id === nextWsId,
                                  );
                                  setDraft((prev) => ({
                                    ...prev,
                                    workspaceId: nextWsId,
                                    ownerNodeId:
                                      nextWs?.owner_node_id ||
                                      prev.ownerNodeId ||
                                      localNodeId,
                                  }));
                                }}
                                className="h-7 rounded-lg border border-zinc-700 bg-zinc-900 px-2 text-xs text-zinc-200 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                              >
                                <option value="">None (General Chat)</option>
                                {workspaces.map((ws) => (
                                  <option key={ws.id} value={ws.id}>
                                    {ws.name}
                                  </option>
                                ))}
                              </select>
                            </>
                          ) : (
                            <span className="text-xs font-mono text-zinc-400 truncate">
                              {selectedWorkspace
                                ? selectedWorkspace.name
                                : "General"}
                            </span>
                          )}
                        </div>

                        {/* Title Slot */}
                        <div className="min-h-[36px] flex items-center">
                          {isEditing ? (
                            <>
                              <label
                                htmlFor="automation-draft-name"
                                className="sr-only"
                              >
                                Automation Name
                              </label>
                              <input
                                id="automation-draft-name"
                                type="text"
                                value={draft.name}
                                onChange={(e) =>
                                  setDraft((prev) => ({
                                    ...prev,
                                    name: e.target.value,
                                  }))
                                }
                                placeholder="e.g. Daily Repo Health Check"
                                className="w-full h-9 rounded-lg border border-zinc-700 bg-zinc-900 px-3 text-base font-semibold tracking-tight text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                                required
                              />
                            </>
                          ) : (
                            <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 leading-snug">
                              {selectedAutomation?.name}
                            </h2>
                          )}
                        </div>
                      </div>

                      {/* Inline Action Row (Detail always; Edit on sm+ since mobile uses sticky bottom bar) */}
                      <div
                        className={`${
                          isEditing ? "hidden sm:flex" : "flex"
                        } items-center gap-2 shrink-0 sm:pt-7`}
                      >
                        {isEditing ? (
                          <>
                            <button
                              key="action-cancel"
                              type="button"
                              onClick={cancelEditing}
                              className="h-9 px-3.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                            >
                              Cancel
                            </button>
                            <button
                              key="action-save"
                              type="button"
                              disabled={busyKey === "save"}
                              onClick={() => void handleSaveDraft()}
                              className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                            >
                              {busyKey === "save" && (
                                <Loader2
                                  className="h-3.5 w-3.5 animate-spin"
                                  aria-hidden="true"
                                />
                              )}
                              {editorMode === "create"
                                ? "Create Automation"
                                : "Save Changes"}
                            </button>
                          </>
                        ) : (
                          selectedAutomation &&
                          selectedOwner && (
                            <>
                              {selectedAutomation.is_running ? (
                                <button
                                  key="action-stop"
                                  type="button"
                                  disabled={
                                    !selectedOwner.isOnline ||
                                    busyKey ===
                                      `cancel:${selectedAutomation.id}`
                                  }
                                  title={
                                    !selectedOwner.isOnline
                                      ? `${selectedOwner.displayName} is offline`
                                      : undefined
                                  }
                                  onClick={() =>
                                    void handleCancelRun(selectedAutomation)
                                  }
                                  className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 px-4 rounded-full bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium transition"
                                >
                                  {busyKey ===
                                  `cancel:${selectedAutomation.id}` ? (
                                    <Loader2
                                      className="h-3.5 w-3.5 animate-spin"
                                      aria-hidden="true"
                                    />
                                  ) : (
                                    <Square
                                      className="h-3 w-3 fill-current"
                                      aria-hidden="true"
                                    />
                                  )}
                                  Stop
                                </button>
                              ) : (
                                <button
                                  key="action-run"
                                  type="button"
                                  disabled={
                                    !selectedOwner.isOnline ||
                                    busyKey === `run:${selectedAutomation.id}`
                                  }
                                  title={
                                    !selectedOwner.isOnline
                                      ? `${selectedOwner.displayName} is offline`
                                      : undefined
                                  }
                                  onClick={() =>
                                    void handleRunNow(selectedAutomation)
                                  }
                                  className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                                >
                                  {busyKey ===
                                  `run:${selectedAutomation.id}` ? (
                                    <Loader2
                                      className="h-3.5 w-3.5 animate-spin"
                                      aria-hidden="true"
                                    />
                                  ) : (
                                    <Play
                                      className="h-3 w-3 fill-current"
                                      aria-hidden="true"
                                    />
                                  )}
                                  Run Now
                                </button>
                              )}

                              <button
                                key="action-edit"
                                type="button"
                                onClick={() => openEditMode(selectedAutomation)}
                                className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 px-4 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                              >
                                <Pencil
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                                Edit
                              </button>

                              <button
                                key="action-delete"
                                type="button"
                                onClick={() =>
                                  setConfirmDeleteId(
                                    confirmDeleteId === selectedAutomation.id
                                      ? null
                                      : selectedAutomation.id,
                                  )
                                }
                                className="inline-flex items-center justify-center h-10 w-10 sm:h-9 sm:w-9 rounded-full border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 text-zinc-400 hover:text-rose-200 transition shrink-0"
                                title="Delete automation"
                                aria-label="Delete automation"
                              >
                                <Trash2
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                              </button>
                            </>
                          )
                        )}
                      </div>
                    </div>

                    {!isEditing &&
                      selectedAutomation &&
                      confirmDeleteId === selectedAutomation.id && (
                        <div className="rounded-xl border border-rose-500/35 overflow-hidden">
                          <InlineConfirm
                            variant="bar"
                            prompt={`Delete "${selectedAutomation.name}"? Past Orchestrate threads will be preserved.`}
                            confirmLabel="Confirm Delete"
                            busy={busyKey === `delete:${selectedAutomation.id}`}
                            onConfirm={() =>
                              void handleDelete(selectedAutomation)
                            }
                            onCancel={() => setConfirmDeleteId(null)}
                          />
                        </div>
                      )}
                  </div>

                  {/* 2. Prompt Card (Calm border, identical typography in Detail & Edit) */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
                    <div className="px-4 py-3 border-b border-zinc-800/80 flex items-center justify-between gap-2">
                      {isEditing ? (
                        <label
                          htmlFor="automation-draft-prompt"
                          className="text-xs font-semibold text-zinc-400"
                        >
                          Prompt
                        </label>
                      ) : (
                        <span className="text-xs font-semibold text-zinc-400">
                          Prompt
                        </span>
                      )}
                    </div>
                    <div className="p-4">
                      {isEditing ? (
                        <textarea
                          id="automation-draft-prompt"
                          rows={4}
                          value={draft.prompt}
                          onChange={(e) =>
                            setDraft((prev) => ({
                              ...prev,
                              prompt: e.target.value,
                            }))
                          }
                          placeholder="Describe what the agent should inspect, verify, or produce on each run..."
                          className="w-full rounded-xl border border-zinc-700 bg-zinc-950 px-3 py-2.5 text-sm leading-relaxed text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 resize-y"
                          required
                        />
                      ) : (
                        <p className="text-sm text-zinc-200 whitespace-pre-wrap leading-relaxed">
                          {selectedAutomation?.prompt}
                        </p>
                      )}
                    </div>
                  </section>

                  {/* 3. Schedule Card (Same summary + Armed switch; smooth in-place expand) */}
                  <ScheduleBuilderCard
                    isEditing={isEditing}
                    schedule={
                      selectedAutomation?.schedule ??
                      buildScheduleFromValues(draft)
                    }
                    enabled={
                      selectedAutomation
                        ? selectedAutomation.enabled
                        : draft.enabled
                    }
                    nextRunAt={selectedAutomation?.next_run_at ?? null}
                    nextRunCountdown={
                      selectedAutomation?.enabled
                        ? formatCountdown(
                            selectedAutomation.next_run_at,
                            nowMs,
                          )
                        : null
                    }
                    nowMs={nowMs}
                    toggleDisabled={
                      selectedAutomation
                        ? busyKey === `toggle:${selectedAutomation.id}`
                        : false
                    }
                    draft={draft}
                    onToggleLiveEnabled={() => {
                      if (selectedAutomation) {
                        void handleToggle(selectedAutomation);
                      }
                    }}
                    onChangeDraft={updateScheduleDraft}
                    onToggleWeekday={toggleWeekday}
                  />

                  {/* 4. Runtime & Permissions Card (Identical row-by-row skeleton in Detail & Edit) */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3">
                      <span className="text-xs font-semibold text-zinc-400">
                        Runtime &amp; Permissions
                      </span>
                    </div>

                    {renderSettingRow(
                      "Execution Mode",
                      <span className="text-xs font-medium text-zinc-100">
                        {formatAgentModeLabel(
                          activeAgentMode,
                          activeIsAndroidWorkspace,
                        )}
                      </span>,
                      <div className="w-full space-y-1">
                        <SegmentedControl<ChatAgentMode>
                          ariaLabel="Execution Mode"
                          size="sm"
                          fullWidth
                          value={draft.agentMode}
                          onChange={(mode) =>
                            setDraft((prev) => ({ ...prev, agentMode: mode }))
                          }
                          options={[
                            { value: "agent", label: "Agent" },
                            { value: "plan", label: "Plan" },
                            { value: "chat", label: "Chat" },
                          ]}
                        />
                        {draft.agentMode === "agent" &&
                          activeIsAndroidWorkspace && (
                            <p className="text-[0.6875rem] text-zinc-500">
                              Files only on Android workspaces (no shell, git,
                              or MCP).
                            </p>
                          )}
                      </div>,
                    )}

                    {renderSettingRow(
                      "Runs On",
                      selectedOwner ? (
                        <span className="inline-flex items-center gap-1.5 text-xs font-medium text-zinc-100 truncate">
                          <StatusDot
                            tone={
                              selectedOwner.isOnline ? "emerald" : "neutral"
                            }
                            className={
                              !selectedOwner.isOnline ? "text-zinc-500" : ""
                            }
                          />
                          <span className="truncate">
                            {selectedOwner.displayName}
                          </span>
                          <span className="text-[0.6875rem] font-mono text-zinc-500 shrink-0">
                            ({selectedOwner.isOnline ? "Online" : "Offline"})
                          </span>
                        </span>
                      ) : null,
                      <select
                        id="automation-owner-node"
                        value={draft.ownerNodeId || localNodeId}
                        onChange={(e) =>
                          setDraft((prev) => ({
                            ...prev,
                            ownerNodeId: e.target.value,
                          }))
                        }
                        className={selectInputClass}
                      >
                        <option value={localNodeId}>
                          {localDisplayName} (This Device)
                        </option>
                        {pairedPeers.map((peer) => (
                          <option key={peer.node_id} value={peer.node_id}>
                            {peer.display_name} (
                            {peer.online ? "Online" : "Offline"})
                          </option>
                        ))}
                        {draft.ownerNodeId &&
                          draft.ownerNodeId !== localNodeId &&
                          !pairedPeers.some(
                            (p) => p.node_id === draft.ownerNodeId,
                          ) && (
                            <option value={draft.ownerNodeId}>
                              {draft.ownerNodeId} (Offline)
                            </option>
                          )}
                      </select>,
                      "automation-owner-node",
                    )}

                    {renderSettingRow(
                      "Model",
                      <span
                        className="text-xs font-medium text-zinc-100 truncate"
                        title={selectedModelLabel}
                      >
                        {selectedModelLabel}
                      </span>,
                      draftOwnerModels.length > 0 ? (
                        <select
                          id="automation-model-override"
                          value={draft.modelId}
                          onChange={(e) =>
                            setDraft((prev) => ({
                              ...prev,
                              modelId: e.target.value,
                            }))
                          }
                          className={selectInputClass}
                        >
                          <option value="">Use currently loaded model</option>
                          {draftOwnerModels.map((m) => (
                            <option key={m.model_id} value={m.model_id}>
                              {m.label}
                            </option>
                          ))}
                        </select>
                      ) : (
                        <span className="text-xs text-zinc-400">
                          Use currently loaded model
                        </span>
                      ),
                      draftOwnerModels.length > 0
                        ? "automation-model-override"
                        : undefined,
                    )}

                    {renderSettingRow(
                      "Thinking Level",
                      <span className="text-xs font-mono uppercase text-zinc-100">
                        {selectedAutomation?.thinking_level ??
                          draft.thinkingLevel}
                      </span>,
                      <select
                        id="automation-thinking-level"
                        value={draft.thinkingLevel}
                        onChange={(e) =>
                          setDraft((prev) => ({
                            ...prev,
                            thinkingLevel: e.target.value as ThinkingLevel,
                          }))
                        }
                        className={selectInputClass}
                      >
                        <option value="auto">Auto</option>
                        <option value="off">Off</option>
                        <option value="on">On (Binary)</option>
                        <option value="minimal">Minimal</option>
                        <option value="low">Low</option>
                        <option value="medium">Medium</option>
                        <option value="high">High</option>
                        <option value="xhigh">XHigh</option>
                        <option value="max">Max</option>
                      </select>,
                      "automation-thinking-level",
                    )}

                    {activeAgentMode === "agent" &&
                      selectedWorkspace &&
                      !isAndroidHostedWorkspace(selectedWorkspace) &&
                      renderSettingRow(
                        "Checkpoints",
                        <span className="inline-flex items-center gap-1.5 text-xs text-zinc-200">
                          <GitCommitHorizontal
                            className="h-3.5 w-3.5 text-violet-400 shrink-0"
                            aria-hidden="true"
                          />
                          <span>
                            Isolated internal snapshots · Selective undo per
                            run, subagent &amp; file
                          </span>
                        </span>,
                        <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400">
                          <GitCommitHorizontal
                            className="h-3.5 w-3.5 text-violet-400 shrink-0"
                            aria-hidden="true"
                          />
                          <span>
                            Isolated internal checkpoints per run &amp; subagent
                            (never touches your Git repo)
                          </span>
                        </span>,
                      )}

                    {activeAgentMode === "agent" &&
                      renderSettingRow(
                        "Permissions",
                        <span className="text-xs font-medium text-zinc-100">
                          {formatTrustProfileLabel(
                            selectedAutomation?.trust_profile,
                          )}
                        </span>,
                        <select
                          id="automation-trust-profile"
                          value={draft.trustProfile}
                          onChange={(e) =>
                            setDraft((prev) => ({
                              ...prev,
                              trustProfile: e.target.value as
                                | TrustProfile
                                | "",
                            }))
                          }
                          className={selectInputClass}
                        >
                          <option value="">Inherit Workspace</option>
                          <option value="strict">
                            Strict (Approve writes &amp; shell)
                          </option>
                          <option value="standard_dev">
                            Standard Dev (Safe local dev)
                          </option>
                          <option value="trusted">Trusted (Autonomous)</option>
                        </select>,
                        "automation-trust-profile",
                      )}

                    {activeAgentMode === "agent" &&
                      renderSettingRow(
                        "Approval Timeout",
                        <span className="text-xs font-medium text-zinc-100">
                          {formatApprovalTimeoutLabel(
                            selectedAutomation?.approval_timeout_secs,
                          )}
                        </span>,
                        <select
                          id="automation-approval-timeout"
                          value={draft.approvalTimeoutSecs}
                          onChange={(e) =>
                            setDraft((prev) => ({
                              ...prev,
                              approvalTimeoutSecs: e.target.value,
                            }))
                          }
                          className={selectInputClass}
                        >
                          <option value="">5 minutes (Default)</option>
                          <option value="60">1 minute</option>
                          <option value="120">2 minutes</option>
                          <option value="600">10 minutes</option>
                          <option value="900">15 minutes</option>
                          <option value="0">Auto-deny immediately</option>
                        </select>,
                        "automation-approval-timeout",
                      )}
                  </section>

                  {/* 5. Run History (ONLY rendered in Detail view — hidden while editing/creating) */}
                  {editorMode === "view" &&
                    selectedAutomation &&
                    selectedOwner && (
                      <section className="space-y-2.5">
                        <div className="flex items-center justify-between gap-2 px-0.5">
                          <div className="flex items-center gap-2">
                            <h4 className="text-xs font-semibold text-zinc-400">
                              Run History
                            </h4>
                            <span className="text-[0.6875rem] font-mono text-zinc-500">
                              {runs.length}
                            </span>
                          </div>
                          {loadingRuns && (
                            <Loader2
                              className="h-3.5 w-3.5 text-zinc-400 animate-spin"
                              aria-hidden="true"
                            />
                          )}
                        </div>

                        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                          {runs.length === 0 ? (
                            <div className="p-6 text-center text-xs text-zinc-500 space-y-2.5">
                              <p>No runs recorded yet.</p>
                              <button
                                type="button"
                                disabled={!selectedOwner.isOnline}
                                onClick={() =>
                                  void handleRunNow(selectedAutomation)
                                }
                                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
                              >
                                <Play
                                  className="h-3 w-3 fill-current"
                                  aria-hidden="true"
                                />
                                Run First Execution
                              </button>
                            </div>
                          ) : (
                            runs.map((run) => {
                              const meta = runStatusMeta(run.status);
                              const expanded = !!expandedRunIds[run.id];
                              const runCps = runCheckpoints[run.id] ?? [];
                              const changesOpen = openChangesRunId === run.id;
                              const hasPreview = Boolean(
                                run.output_preview || run.error_text,
                              );

                              return (
                                <div key={run.id} className="p-4 space-y-2.5">
                                  <div className="flex flex-wrap items-center justify-between gap-2">
                                    <div className="flex flex-wrap items-center gap-2 min-w-0">
                                      <StatusPill
                                        tone={meta.tone}
                                        pulse={run.status === "running"}
                                        dotColor={meta.dot}
                                      >
                                        {run.status === "running" ? (
                                          <Loader2
                                            className="h-3 w-3 animate-spin"
                                            aria-hidden="true"
                                          />
                                        ) : run.status === "succeeded" ? (
                                          <CheckCircle2
                                            className="h-3 w-3"
                                            aria-hidden="true"
                                          />
                                        ) : run.status === "failed" ? (
                                          <XCircle
                                            className="h-3 w-3"
                                            aria-hidden="true"
                                          />
                                        ) : (
                                          <AlertCircle
                                            className="h-3 w-3"
                                            aria-hidden="true"
                                          />
                                        )}
                                        {meta.label}
                                      </StatusPill>

                                      <MetaTag tone="neutral" mono>
                                        {run.trigger === "schedule"
                                          ? "Scheduled"
                                          : "Manual"}
                                      </MetaTag>

                                      {run.tool_calls_count > 0 && (
                                        <MetaTag tone="violet" mono>
                                          <Wrench
                                            className="h-2.5 w-2.5"
                                            aria-hidden="true"
                                          />
                                          {run.tool_calls_count} tool
                                          {run.tool_calls_count > 1 ? "s" : ""}
                                        </MetaTag>
                                      )}

                                      <span className="text-[0.6875rem] font-mono tabular-nums text-zinc-500">
                                        {formatRelativeTime(
                                          run.started_at,
                                          nowMs,
                                        )}{" "}
                                        ·{" "}
                                        {formatDuration(
                                          run.started_at,
                                          run.ended_at,
                                          nowMs,
                                        )}
                                      </span>
                                    </div>

                                    <div className="flex items-center gap-1.5 shrink-0">
                                      {runCps.length > 0 ? (
                                        <button
                                          type="button"
                                          onClick={() =>
                                            setOpenChangesRunId((prev) =>
                                              prev === run.id ? null : run.id,
                                            )
                                          }
                                          className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[0.6875rem] transition ${
                                            changesOpen
                                              ? "border border-violet-400/35 bg-violet-500/15 text-violet-200 font-medium"
                                              : "text-zinc-300 hover:text-zinc-100 hover:bg-zinc-800/70"
                                          }`}
                                        >
                                          <GitCommitHorizontal
                                            className="h-3 w-3"
                                            aria-hidden="true"
                                          />
                                          Changes ({runCps.length})
                                        </button>
                                      ) : (
                                        selectedAutomation.agent_mode ===
                                          "agent" &&
                                        run.status !== "running" && (
                                          <span className="px-2 py-0.5 text-[0.6875rem] text-zinc-500">
                                            No file changes
                                          </span>
                                        )
                                      )}

                                      {hasPreview && (
                                        <button
                                          type="button"
                                          onClick={() =>
                                            setExpandedRunIds((prev) => ({
                                              ...prev,
                                              [run.id]: !prev[run.id],
                                            }))
                                          }
                                          className="inline-flex items-center gap-1 px-2 py-1 rounded-full text-[0.6875rem] text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                                        >
                                          <ChevronDown
                                            className={`h-3.5 w-3.5 transition-transform ${
                                              expanded ? "rotate-180" : ""
                                            }`}
                                          />
                                          {expanded ? "Hide" : "Output"}
                                        </button>
                                      )}

                                      {run.goal_id && (
                                        <button
                                          type="button"
                                          onClick={() =>
                                            onOpenRunInOrchestrate(
                                              run.goal_id!,
                                              selectedAutomation.workspace_id,
                                            )
                                          }
                                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:border-violet-500/45 hover:bg-violet-500/15 text-zinc-200 hover:text-violet-200 text-[0.6875rem] font-medium transition"
                                        >
                                          Open in Orchestrate
                                          <ArrowUpRight
                                            className="h-3 w-3"
                                            aria-hidden="true"
                                          />
                                        </button>
                                      )}
                                    </div>
                                  </div>

                                  {runCps.length > 0 && (
                                    <ChangeCheckpointsPanel
                                      daemonPort={daemonPort}
                                      checkpoints={runCps}
                                      groupUndoScope={{
                                        kind: "run",
                                        run_id: run.id,
                                      }}
                                      groupUndoLabel="Undo Run"
                                      variant="automate"
                                      expanded={changesOpen}
                                      onToggleExpanded={() =>
                                        setOpenChangesRunId((prev) =>
                                          prev === run.id ? null : run.id,
                                        )
                                      }
                                      onChanged={() =>
                                        refreshRunCheckpoints(runs)
                                      }
                                    />
                                  )}

                                  {expanded &&
                                    hasPreview &&
                                    (run.error_text ? (
                                      <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 p-3 text-xs whitespace-pre-wrap leading-relaxed text-rose-200 font-mono">
                                        {run.error_text}
                                      </div>
                                    ) : (
                                      <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/80 p-3.5">
                                        <MarkdownContent
                                          content={run.output_preview ?? ""}
                                          compact
                                        />
                                      </div>
                                    ))}
                                </div>
                              );
                            })
                          )}
                        </div>
                      </section>
                    )}
                </form>
              ) : (
                <div className="h-full flex items-center justify-center text-xs text-zinc-500">
                  {loading
                    ? "Loading automations…"
                    : "Select an automation to inspect its schedule and run history."}
                </div>
              )}
            </div>

            {/* Mobile Sticky Save / Cancel Footer (only visible on < sm when editing/creating) */}
            {isEditing && (
              <div className="sm:hidden border-t border-zinc-800/80 bg-zinc-950/95 backdrop-blur px-4 pt-3 safe-bottom flex items-center gap-2.5 shrink-0">
                <button
                  type="button"
                  onClick={cancelEditing}
                  className="flex-1 h-10 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  form="automation-editor-form"
                  disabled={busyKey === "save"}
                  className="flex-[1.6] inline-flex items-center justify-center gap-1.5 h-10 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-semibold transition"
                >
                  {busyKey === "save" && (
                    <Loader2
                      className="h-3.5 w-3.5 animate-spin"
                      aria-hidden="true"
                    />
                  )}
                  {editorMode === "create"
                    ? "Create Automation"
                    : "Save Changes"}
                </button>
              </div>
            )}
          </div>
        </div>
      )}
    </section>
  );
}
