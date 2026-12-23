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
  FolderGit2,
  Loader2,
  Menu,
  PanelLeftClose,
  PanelLeftOpen,
  Pencil,
  Play,
  Plus,
  Sparkles,
  Square,
  Trash2,
  Wrench,
  X,
  XCircle,
  Zap,
} from "lucide-react";
import {
  cancelAutomationRun,
  createAutomation,
  deleteAutomation,
  listAutomationRuns,
  listAutomations,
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
  ChatAgentMode,
  InstalledModel,
  PairedPeerStatusView,
  RegisteredWorkspace,
  ThinkingLevel,
  TrustProfile,
  UpsertAutomationRequest,
} from "../types";
import { useToast } from "./ui/Toast";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { MarkdownContent } from "./MarkdownContent";
import {
  AutomationTreePanel,
  type AutomateFilter,
} from "./automate/AutomationTreePanel";

type ScheduleKind = AutomationSchedule["kind"];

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
  onSetSection?: (section: "orchestrate" | "sharing") => void;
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
  cronExpression: string;
  enabled: boolean;
  trustProfile: TrustProfile | "";
  approvalTimeoutSecs: string;
}

function formatTrustProfileLabel(profile: TrustProfile): string {
  switch (profile) {
    case "strict":
      return "Strict";
    case "standard_dev":
      return "Standard Dev";
    case "trusted":
      return "Trusted";
  }
}

const WEEKDAY_LABELS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;

const INTERVAL_PRESETS = [
  { label: "15m", minutes: 15 },
  { label: "30m", minutes: 30 },
  { label: "1h", minutes: 60 },
  { label: "6h", minutes: 360 },
  { label: "12h", minutes: 720 },
  { label: "24h", minutes: 1440 },
];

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
      "Review git status, recent commits from the last 24 hours, and run the workspace test suite. Summarize any failures, warnings, or regressions concisely.",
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

  if (auto.schedule.kind === "interval") {
    base.everyMinutes = auto.schedule.every_minutes;
    base.startAtLocal = isoToLocalDateTimeInput(auto.schedule.start_at);
  } else if (auto.schedule.kind === "daily") {
    base.hour = auto.schedule.hour;
    base.minute = auto.schedule.minute;
  } else if (auto.schedule.kind === "weekly") {
    base.weekdays = [...auto.schedule.weekdays];
    base.hour = auto.schedule.hour;
    base.minute = auto.schedule.minute;
  } else if (auto.schedule.kind === "cron") {
    base.cronExpression = auto.schedule.expression;
  }
  return base;
}

function buildScheduleFromDraft(draft: AutomationDraft): AutomationSchedule {
  switch (draft.scheduleKind) {
    case "interval": {
      const startAt = localDateTimeInputToIso(draft.startAtLocal);
      return {
        kind: "interval",
        every_minutes: Math.max(1, Math.min(43200, Math.round(draft.everyMinutes || 1))),
        ...(startAt ? { start_at: startAt } : {}),
      };
    }
    case "daily":
      return {
        kind: "daily",
        hour: Math.max(0, Math.min(23, Math.round(draft.hour || 0))),
        minute: Math.max(0, Math.min(59, Math.round(draft.minute || 0))),
      };
    case "weekly":
      return {
        kind: "weekly",
        weekdays: [...draft.weekdays].sort((a, b) => a - b),
        hour: Math.max(0, Math.min(23, Math.round(draft.hour || 0))),
        minute: Math.max(0, Math.min(59, Math.round(draft.minute || 0))),
      };
    case "cron":
      return {
        kind: "cron",
        expression: draft.cronExpression.trim(),
      };
  }
}

function formatTimeHm(hour: number, minute: number): string {
  return `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;
}

function isoToLocalDateTimeInput(iso: string | null | undefined): string {
  if (!iso) return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function localDateTimeInputToIso(value: string): string | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(value.trim());
  if (!match) return null;
  const [, y, mo, d, h, mi] = match;
  const date = new Date(Number(y), Number(mo) - 1, Number(d), Number(h), Number(mi), 0, 0);
  if (Number.isNaN(date.getTime())) return null;
  return date.toISOString();
}

function formatScheduleStartAt(iso: string | null | undefined): string | null {
  if (!iso) return null;
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return null;
  const monthDay = date.toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
  });
  return `${monthDay}, ${formatTimeHm(date.getHours(), date.getMinutes())}`;
}

function describeSchedule(schedule: AutomationSchedule): string {
  switch (schedule.kind) {
    case "interval": {
      const m = schedule.every_minutes;
      let base: string;
      if (m % 1440 === 0) {
        const d = m / 1440;
        base = d === 1 ? "Every day" : `Every ${d} days`;
      } else if (m % 60 === 0) {
        const h = m / 60;
        base = h === 1 ? "Every hour" : `Every ${h} hours`;
      } else {
        base = `Every ${m} min`;
      }
      const startLabel = formatScheduleStartAt(schedule.start_at);
      return startLabel ? `${base} · from ${startLabel}` : base;
    }
    case "daily":
      return `Daily at ${formatTimeHm(schedule.hour, schedule.minute)}`;
    case "weekly": {
      const days = [...schedule.weekdays]
        .sort((a, b) => a - b)
        .map((d) => WEEKDAY_LABELS[d] ?? "?")
        .join(", ");
      return `${days || "Weekly"} at ${formatTimeHm(schedule.hour, schedule.minute)}`;
    }
    case "cron":
      return `Cron: ${schedule.expression}`;
  }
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

  // Create / Edit drawer
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState<AutomationDraft>(() => createEmptyDraft(workspaces[0]?.id));

  // Clock tick for live countdowns & running durations
  const [nowMs, setNowMs] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 5000);
    return () => window.clearInterval(timer);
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

  const refreshRuns = useCallback(
    async (automationId: string | null) => {
      if (!automationId) {
        setRuns([]);
        return;
      }
      setLoadingRuns(true);
      try {
        const list = await listAutomationRuns(daemonPort, automationId, 40);
        setRuns(list);
      } catch (err) {
        reportError(err);
      } finally {
        setLoadingRuns(false);
      }
    },
    [daemonPort, reportError],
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
      void refreshAutomations();
      if (selectedId) void refreshRuns(selectedId);
    }, 15000);

    return () => {
      active = false;
      if (unlisten) unlisten();
      window.clearInterval(poll);
    };
  }, [refreshAutomations, refreshRuns, selectedId]);

  // Escape closes drawer
  useEffect(() => {
    if (!drawerOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setDrawerOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawerOpen]);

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

  const openCreateDrawer = (
    preset?: (typeof STARTER_TEMPLATES)[number],
    workspaceIdOverride?: string | null,
  ) => {
    setError(null);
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
      if (preset.schedule.kind === "interval") {
        next.everyMinutes = preset.schedule.every_minutes;
        next.startAtLocal = isoToLocalDateTimeInput(preset.schedule.start_at);
      } else if (preset.schedule.kind === "daily") {
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "weekly") {
        next.weekdays = [...preset.schedule.weekdays];
        next.hour = preset.schedule.hour;
        next.minute = preset.schedule.minute;
      } else if (preset.schedule.kind === "cron") {
        next.cronExpression = preset.schedule.expression;
      }
    }
    setDraft(next);
    setDrawerOpen(true);
  };

  const openEditDrawer = (auto: Automation) => {
    setError(null);
    setEditingId(auto.id);
    setDraft(draftFromAutomation(auto, localNodeId));
    setDrawerOpen(true);
  };

  const handleSaveDraft = async (e: React.FormEvent) => {
    e.preventDefault();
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
      draft.scheduleKind === "interval" &&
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
      schedule: buildScheduleFromDraft(draft),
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
      setDrawerOpen(false);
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

  const previewScheduleLabel = useMemo(
    () => describeSchedule(buildScheduleFromDraft(draft)),
    [draft],
  );

  const selectedWorkspace = selectedAutomation?.workspace_id
    ? (workspaceMap.get(selectedAutomation.workspace_id) ?? null)
    : null;
  const selectedOwner = selectedAutomation
    ? resolveOwner(
        selectedAutomation.owner_node_id || selectedAutomation.target_node_id,
      )
    : null;
  const selectedModelLabel = useMemo(() => {
    if (!selectedAutomation?.model_id) return "Loaded model";
    const found = installedModels.find(
      (m) => m.model_id === selectedAutomation.model_id,
    );
    return found
      ? `${found.display_name} (${found.quantization})`
      : selectedAutomation.model_id;
  }, [installedModels, selectedAutomation]);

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
      selectedId={selectedId}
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
        setConfirmDeleteId(null);
        if (variant === "mobile") {
          setMobileDetailOpen(true);
        }
      }}
      onToggleAutomation={(auto) => void handleToggle(auto)}
      onCreateAutomation={(wsId) => openCreateDrawer(undefined, wsId)}
      onRefresh={handleRefreshAll}
    />
  );

  const renderComputePill = () =>
    isDeviceComputing ? (
      <button
        type="button"
        onClick={() =>
          onSetSection?.(isServingRemoteCompute ? "sharing" : "orchestrate")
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

  return (
    <section className="flex-1 flex flex-col min-h-0">
      {!loading && automations.length === 0 ? (
        <div className="flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
          {/* Mobile Header (Empty State) */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0 flex-1">
              <button
                type="button"
                onClick={() => onOpenMobileNav?.()}
                aria-label="Open navigation menu"
                className="md:hidden relative h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
              >
                <Menu className="h-4 w-4" aria-hidden="true" />
                {hasMobileNavActivity && (
                  <span className="absolute -top-0.5 -right-0.5 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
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
                onClick={() => openCreateDrawer()}
                className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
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
              onClick={() => openCreateDrawer()}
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
                    onClick={() => openCreateDrawer(tpl)}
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
          {railOpen && (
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
          {!mobileDetailOpen && (
            <div className="lg:hidden flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
              <header className="safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
                <div className="flex items-center gap-2.5 min-w-0 flex-1">
                  <button
                    type="button"
                    onClick={() => onOpenMobileNav?.()}
                    aria-label="Open navigation menu"
                    className="md:hidden relative h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
                  >
                    <Menu className="h-4 w-4" aria-hidden="true" />
                    {hasMobileNavActivity && (
                      <span className="absolute -top-0.5 -right-0.5 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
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
                  <button
                    type="button"
                    onClick={() => openCreateDrawer()}
                    className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                    title="New automation"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>New</span>
                  </button>
                </div>
              </header>

              {renderTree("mobile")}
            </div>
          )}

          {/* Main Detail Column (Desktop always; Mobile Page 2 when mobileDetailOpen) */}
          <div
            className={`${
              mobileDetailOpen ? "flex" : "hidden lg:flex"
            } flex-1 flex-col min-w-0 min-h-0 bg-zinc-950 ${
              isResizingRail ? "pointer-events-none" : ""
            }`}
          >
            {/* Mobile / Tablet Page 2: Sticky Detail Header */}
            {selectedAutomation && (
              <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
                <button
                  type="button"
                  onClick={() => setMobileDetailOpen(false)}
                  aria-label="Back to automations"
                  className="h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
                >
                  <ArrowLeft className="h-4 w-4" aria-hidden="true" />
                </button>

                <div className="flex-1 min-w-0 px-0.5">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                      {selectedAutomation.name}
                    </span>
                    <StatusDot
                      tone={
                        selectedAutomation.is_running
                          ? "violet"
                          : selectedAutomation.enabled
                            ? "emerald"
                            : "neutral"
                      }
                      pulse={selectedAutomation.is_running}
                    />
                  </div>
                  <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                    {selectedWorkspace ? `${selectedWorkspace.name} · ` : ""}
                    {describeSchedule(selectedAutomation.schedule)}
                  </div>
                </div>

                <div className="flex items-center gap-1.5 shrink-0">
                  {selectedAutomation.is_running ? (
                    <button
                      type="button"
                      disabled={
                        !selectedOwner?.isOnline ||
                        busyKey === `cancel:${selectedAutomation.id}`
                      }
                      onClick={() => void handleCancelRun(selectedAutomation)}
                      className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium shrink-0 transition"
                    >
                      {busyKey === `cancel:${selectedAutomation.id}` ? (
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
                      type="button"
                      disabled={
                        !selectedOwner?.isOnline ||
                        busyKey === `run:${selectedAutomation.id}`
                      }
                      onClick={() => void handleRunNow(selectedAutomation)}
                      className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium shrink-0 transition"
                    >
                      {busyKey === `run:${selectedAutomation.id}` ? (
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
                      Run
                    </button>
                  )}
                </div>
              </header>
            )}

            {/* Desktop Quiet Single-Line Header */}
            <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
              <div className="flex items-center gap-2.5 min-w-0">
                <button
                  type="button"
                  onClick={toggleRailOpen}
                  className="h-7 w-7 rounded-lg border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center transition shrink-0"
                  title={
                    railOpen
                      ? "Collapse automations rail"
                      : "Show automations rail"
                  }
                  aria-label={
                    railOpen
                      ? "Collapse automations rail"
                      : "Show automations rail"
                  }
                >
                  {railOpen ? (
                    <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
                  ) : (
                    <PanelLeftOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                </button>

                {selectedWorkspace && (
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
                  {selectedAutomation ? selectedAutomation.name : "Automate"}
                </span>

                {selectedAutomation &&
                  (selectedAutomation.is_running ? (
                    <StatusPill tone="violet" pulse dotColor="bg-violet-400">
                      Running
                    </StatusPill>
                  ) : selectedAutomation.enabled ? (
                    <StatusPill tone="emerald" dotColor="bg-emerald-400">
                      Armed
                    </StatusPill>
                  ) : (
                    <StatusPill tone="neutral">Paused</StatusPill>
                  ))}
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {!railOpen && (
                  <button
                    type="button"
                    onClick={() => openCreateDrawer()}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    New
                  </button>
                )}

                {selectedAutomation && selectedOwner && (
                  <>
                    {selectedAutomation.is_running ? (
                      <button
                        type="button"
                        disabled={
                          !selectedOwner.isOnline ||
                          busyKey === `cancel:${selectedAutomation.id}`
                        }
                        title={
                          !selectedOwner.isOnline
                            ? `${selectedOwner.displayName} is offline`
                            : undefined
                        }
                        onClick={() => void handleCancelRun(selectedAutomation)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        {busyKey === `cancel:${selectedAutomation.id}` ? (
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
                        onClick={() => void handleRunNow(selectedAutomation)}
                        className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        {busyKey === `run:${selectedAutomation.id}` ? (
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
                      type="button"
                      onClick={() => openEditDrawer(selectedAutomation)}
                      className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                    >
                      <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                      Edit
                    </button>

                    <button
                      type="button"
                      onClick={() =>
                        setConfirmDeleteId(
                          confirmDeleteId === selectedAutomation.id
                            ? null
                            : selectedAutomation.id,
                        )
                      }
                      className="inline-flex items-center justify-center h-7 w-7 rounded-lg border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 text-zinc-400 hover:text-rose-200 transition"
                      title="Delete automation"
                      aria-label="Delete automation"
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </>
                )}
              </div>
            </header>

            {/* Centered Editorial Detail Canvas */}
            <div className="flex-1 overflow-y-auto min-h-0 px-4 sm:px-6 py-5 safe-bottom">
              {selectedAutomation && selectedOwner ? (
                <div className="max-w-3xl mx-auto space-y-5">
                  {confirmDeleteId === selectedAutomation.id && (
                    <div className="rounded-xl border border-rose-500/35 overflow-hidden">
                      <InlineConfirm
                        variant="bar"
                        prompt={`Delete "${selectedAutomation.name}"? Past Orchestrate threads will be preserved.`}
                        confirmLabel="Confirm Delete"
                        busy={busyKey === `delete:${selectedAutomation.id}`}
                        onConfirm={() => void handleDelete(selectedAutomation)}
                        onCancel={() => setConfirmDeleteId(null)}
                      />
                    </div>
                  )}

                  {/* Mobile-only Status + Edit/Delete Strip */}
                  <div className="flex lg:hidden flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      {selectedAutomation.is_running ? (
                        <StatusPill tone="violet" pulse dotColor="bg-violet-400">
                          Running
                        </StatusPill>
                      ) : selectedAutomation.enabled ? (
                        <StatusPill tone="emerald" dotColor="bg-emerald-400">
                          Armed
                        </StatusPill>
                      ) : (
                        <StatusPill tone="neutral">Paused</StatusPill>
                      )}
                      {selectedAutomation.enabled &&
                        selectedAutomation.next_run_at && (
                          <span className="text-xs font-mono tabular-nums text-violet-300">
                            Next{" "}
                            {formatCountdown(
                              selectedAutomation.next_run_at,
                              nowMs,
                            )}
                          </span>
                        )}
                    </div>
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => openEditDrawer(selectedAutomation)}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                      >
                        <Pencil className="h-3 w-3" aria-hidden="true" />
                        Edit
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          setConfirmDeleteId(
                            confirmDeleteId === selectedAutomation.id
                              ? null
                              : selectedAutomation.id,
                          )
                        }
                        className="inline-flex items-center justify-center h-7 w-7 rounded-lg border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 text-zinc-400 hover:text-rose-200 transition"
                        title="Delete automation"
                        aria-label="Delete automation"
                      >
                        <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                      </button>
                    </div>
                  </div>

                  {/* Compact 4-Tile Spec Strip */}
                  <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 text-xs">
                    <div className="rounded-xl border border-zinc-800/80 bg-zinc-900/40 px-3 py-2">
                      <div className="text-[0.6875rem] text-zinc-500">
                        Schedule
                      </div>
                      <div className="text-zinc-100 font-mono truncate mt-0.5">
                        {describeSchedule(selectedAutomation.schedule)}
                      </div>
                      <div
                        className={`text-[0.6875rem] font-mono tabular-nums mt-0.5 ${
                          selectedAutomation.enabled
                            ? "text-violet-300"
                            : "text-zinc-500"
                        }`}
                      >
                        {selectedAutomation.enabled
                          ? `Next ${formatCountdown(selectedAutomation.next_run_at, nowMs)}`
                          : "Paused"}
                      </div>
                    </div>

                    <div className="rounded-xl border border-zinc-800/80 bg-zinc-900/40 px-3 py-2">
                      <div className="text-[0.6875rem] text-zinc-500">
                        Mode &amp; Trust
                      </div>
                      <div className="text-zinc-100 font-mono uppercase mt-0.5">
                        {selectedAutomation.agent_mode}
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                        {selectedAutomation.agent_mode === "agent" &&
                        selectedAutomation.trust_profile
                          ? formatTrustProfileLabel(
                              selectedAutomation.trust_profile,
                            )
                          : selectedAutomation.agent_mode === "agent"
                            ? "Workspace default"
                            : "No tool writes"}
                      </div>
                    </div>

                    <div className="rounded-xl border border-zinc-800/80 bg-zinc-900/40 px-3 py-2">
                      <div className="text-[0.6875rem] text-zinc-500">
                        Runs On
                      </div>
                      <div className="flex items-center gap-1.5 text-zinc-100 truncate mt-0.5">
                        <StatusDot
                          tone={selectedOwner.isOnline ? "emerald" : "neutral"}
                          className={
                            !selectedOwner.isOnline ? "text-zinc-500" : ""
                          }
                        />
                        <span className="truncate">
                          {selectedOwner.displayName}
                        </span>
                      </div>
                      <div className="text-[0.6875rem] font-mono text-zinc-500 mt-0.5">
                        {selectedOwner.isOnline ? "Online" : "Offline"}
                      </div>
                    </div>

                    <div className="rounded-xl border border-zinc-800/80 bg-zinc-900/40 px-3 py-2">
                      <div className="text-[0.6875rem] text-zinc-500">
                        Model &amp; Thinking
                      </div>
                      <div
                        className="text-zinc-100 truncate mt-0.5"
                        title={selectedModelLabel}
                      >
                        {selectedModelLabel}
                      </div>
                      <div className="text-[0.6875rem] font-mono uppercase text-zinc-400 mt-0.5">
                        Think: {selectedAutomation.thinking_level}
                      </div>
                    </div>
                  </div>

                  {/* Prompt Well */}
                  <div className="rounded-xl border border-zinc-800/90 bg-zinc-900/35 p-4 space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[0.6875rem] uppercase tracking-wider font-semibold text-zinc-500">
                        Prompt
                      </span>
                      <span className="text-[0.6875rem] font-mono text-zinc-500 truncate">
                        {selectedWorkspace ? selectedWorkspace.name : "General"}
                      </span>
                    </div>
                    <p className="text-sm text-zinc-200 whitespace-pre-wrap leading-relaxed">
                      {selectedAutomation.prompt}
                    </p>
                  </div>

                  {/* Run History */}
                  <div className="space-y-2.5">
                    <div className="flex items-center justify-between gap-2 px-0.5">
                      <div className="flex items-center gap-2">
                        <h4 className="text-xs font-semibold uppercase tracking-wider text-zinc-400">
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

                    <div className="rounded-2xl border border-zinc-800/90 bg-zinc-900/40 divide-y divide-zinc-800/80 overflow-hidden">
                      {runs.length === 0 ? (
                        <div className="p-6 text-center text-xs text-zinc-500 space-y-2.5">
                          <p>No runs recorded yet.</p>
                          <button
                            type="button"
                            disabled={!selectedOwner.isOnline}
                            onClick={() =>
                              void handleRunNow(selectedAutomation)
                            }
                            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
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
                          const hasPreview = Boolean(
                            run.output_preview || run.error_text,
                          );

                          return (
                            <div key={run.id} className="p-3.5 space-y-2.5">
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
                                    {formatRelativeTime(run.started_at, nowMs)}{" "}
                                    ·{" "}
                                    {formatDuration(
                                      run.started_at,
                                      run.ended_at,
                                      nowMs,
                                    )}
                                  </span>
                                </div>

                                <div className="flex items-center gap-1.5 shrink-0">
                                  {hasPreview && (
                                    <button
                                      type="button"
                                      onClick={() =>
                                        setExpandedRunIds((prev) => ({
                                          ...prev,
                                          [run.id]: !prev[run.id],
                                        }))
                                      }
                                      className="inline-flex items-center gap-1 px-2 py-1 rounded-lg text-[0.6875rem] text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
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
                                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:border-violet-500/45 hover:bg-violet-500/15 text-zinc-200 hover:text-violet-200 text-[0.6875rem] font-medium transition"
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

                              {expanded && hasPreview && (
                                run.error_text ? (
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
                                )
                              )}
                            </div>
                          );
                        })
                      )}
                    </div>
                  </div>
                </div>
              ) : (
                <div className="h-full flex items-center justify-center text-xs text-zinc-500">
                  {loading
                    ? "Loading automations…"
                    : "Select an automation to inspect its schedule and run history."}
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Responsive Create / Edit Drawer (Desktop right-dock, Mobile bottom sheet) */}
      {drawerOpen && (
        <div
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
          onClick={() => setDrawerOpen(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full md:max-w-lg bg-zinc-900 border-t md:border-t-0 md:border-l border-zinc-800 rounded-t-3xl md:rounded-none max-h-[88dvh] md:max-h-none md:h-full flex flex-col shadow-2xl overflow-hidden"
          >
            {/* Mobile grab handle */}
            <div className="md:hidden pt-2.5 pb-1 flex justify-center">
              <span className="w-10 h-1 rounded-full bg-zinc-700" />
            </div>

            <div className="px-5 py-3.5 border-b border-zinc-800 flex items-center justify-between gap-2 shrink-0">
              <div className="flex items-center gap-2">
                <Sparkles className="h-4 w-4 text-violet-400" aria-hidden="true" />
                <h3 className="text-sm font-semibold text-zinc-100">
                  {editingId ? "Edit Automation" : "New Automation"}
                </h3>
              </div>
              <button
                type="button"
                onClick={() => setDrawerOpen(false)}
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 flex items-center justify-center text-zinc-400 hover:text-zinc-200 transition"
                aria-label="Close drawer"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <form
              onSubmit={(e) => void handleSaveDraft(e)}
              className="flex-1 min-h-0 overflow-y-auto p-5 space-y-4"
            >
              {/* Name */}
              <div className="space-y-1.5">
                <label
                  htmlFor="automation-draft-name"
                  className="block text-[0.6875rem] font-medium text-zinc-300"
                >
                  Name
                </label>
                <input
                  id="automation-draft-name"
                  type="text"
                  value={draft.name}
                  onChange={(e) =>
                    setDraft((prev) => ({ ...prev, name: e.target.value }))
                  }
                  placeholder="e.g. Daily Repo Health Check"
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  required
                />
              </div>

              {/* Prompt */}
              <div className="space-y-1.5">
                <label
                  htmlFor="automation-draft-prompt"
                  className="block text-[0.6875rem] font-medium text-zinc-300"
                >
                  Prompt
                </label>
                <textarea
                  id="automation-draft-prompt"
                  rows={4}
                  value={draft.prompt}
                  onChange={(e) =>
                    setDraft((prev) => ({ ...prev, prompt: e.target.value }))
                  }
                  placeholder="Describe what the agent should inspect, verify, or produce on each run..."
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 resize-y"
                  required
                />
              </div>

              {/* Schedule Builder */}
              <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 space-y-3">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[0.6875rem] font-semibold text-zinc-200">
                    Schedule
                  </span>
                  <span className="text-[0.6875rem] font-mono text-violet-300">
                    {previewScheduleLabel}
                  </span>
                </div>

                <SegmentedControl<ScheduleKind>
                  ariaLabel="Schedule type"
                  size="sm"
                  fullWidthMobile
                  value={draft.scheduleKind}
                  onChange={(kind) =>
                    setDraft((prev) => ({ ...prev, scheduleKind: kind }))
                  }
                  options={[
                    { value: "interval", label: "Interval" },
                    { value: "daily", label: "Daily" },
                    { value: "weekly", label: "Weekly" },
                    { value: "cron", label: "Cron" },
                  ]}
                />

                {draft.scheduleKind === "interval" && (
                  <div className="space-y-2">
                    <div className="flex flex-wrap gap-1.5">
                      {INTERVAL_PRESETS.map((p) => (
                        <button
                          key={p.minutes}
                          type="button"
                          onClick={() =>
                            setDraft((prev) => ({
                              ...prev,
                              everyMinutes: p.minutes,
                            }))
                          }
                          className={`px-2 py-1 rounded-lg text-[0.6875rem] font-mono border transition ${
                            draft.everyMinutes === p.minutes
                              ? "bg-violet-500/20 border-violet-400/40 text-violet-200"
                              : "bg-zinc-900 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                          }`}
                        >
                          {p.label}
                        </button>
                      ))}
                    </div>
                    <div className="flex items-center gap-2">
                      <label
                        htmlFor="automation-every-minutes"
                        className="text-[0.6875rem] text-zinc-400"
                      >
                        Every
                      </label>
                      <input
                        id="automation-every-minutes"
                        type="number"
                        min={1}
                        max={43200}
                        aria-describedby="automation-every-minutes-unit"
                        value={draft.everyMinutes}
                        onChange={(e) =>
                          setDraft((prev) => ({
                            ...prev,
                            everyMinutes: Math.max(1, Number(e.target.value) || 1),
                          }))
                        }
                        className="w-24 rounded-lg border border-zinc-700 bg-zinc-900 px-2.5 py-1.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500"
                      />
                      <span
                        id="automation-every-minutes-unit"
                        className="text-[0.6875rem] text-zinc-400"
                      >
                        minutes
                      </span>
                    </div>
                    <div className="space-y-1.5 pt-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <label
                          htmlFor="automation-interval-start-at"
                          className="text-[0.6875rem] text-zinc-400"
                        >
                          Start at
                        </label>
                        <input
                          id="automation-interval-start-at"
                          type="datetime-local"
                          aria-describedby="automation-interval-start-at-help"
                          value={draft.startAtLocal}
                          onChange={(e) =>
                            setDraft((prev) => ({
                              ...prev,
                              startAtLocal: e.target.value,
                            }))
                          }
                          className="rounded-lg border border-zinc-700 bg-zinc-900 px-2.5 py-1.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500"
                        />
                        {draft.startAtLocal && (
                          <button
                            type="button"
                            onClick={() =>
                              setDraft((prev) => ({
                                ...prev,
                                startAtLocal: "",
                              }))
                            }
                            className="px-2 py-1 rounded-lg text-[0.6875rem] text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                          >
                            Clear
                          </button>
                        )}
                      </div>
                      <p
                        id="automation-interval-start-at-help"
                        className="text-[0.6875rem] text-zinc-500"
                      >
                        Leave blank to start immediately; past times align to the next interval slot.
                      </p>
                    </div>
                  </div>
                )}

                {(draft.scheduleKind === "daily" ||
                  draft.scheduleKind === "weekly") && (
                  <div className="space-y-3">
                    {draft.scheduleKind === "weekly" && (
                      <div className="flex flex-wrap gap-1.5">
                        {WEEKDAY_LABELS.map((label, idx) => {
                          const active = draft.weekdays.includes(idx);
                          return (
                            <button
                              key={label}
                              type="button"
                              onClick={() => toggleWeekday(idx)}
                              className={`px-2.5 py-1 rounded-lg text-[0.6875rem] font-medium border transition ${
                                active
                                  ? "bg-violet-500/20 border-violet-400/40 text-violet-200"
                                  : "bg-zinc-900 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                              }`}
                            >
                              {label}
                            </button>
                          );
                        })}
                      </div>
                    )}

                    <div className="flex items-center gap-2">
                      <label
                        htmlFor="automation-local-time"
                        className="text-[0.6875rem] text-zinc-400"
                      >
                        Local time
                      </label>
                      <input
                        id="automation-local-time"
                        type="time"
                        value={formatTimeHm(draft.hour, draft.minute)}
                        onChange={(e) => {
                          const [h, m] = e.target.value.split(":").map(Number);
                          if (!Number.isNaN(h) && !Number.isNaN(m)) {
                            setDraft((prev) => ({
                              ...prev,
                              hour: h,
                              minute: m,
                            }));
                          }
                        }}
                        className="rounded-lg border border-zinc-700 bg-zinc-900 px-2.5 py-1.5 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500"
                      />
                    </div>
                  </div>
                )}

                {draft.scheduleKind === "cron" && (
                  <div className="space-y-1.5">
                    <label htmlFor="automation-cron-expression" className="sr-only">
                      Cron expression
                    </label>
                    <input
                      id="automation-cron-expression"
                      type="text"
                      aria-describedby="automation-cron-help"
                      value={draft.cronExpression}
                      onChange={(e) =>
                        setDraft((prev) => ({
                          ...prev,
                          cronExpression: e.target.value,
                        }))
                      }
                      placeholder="0 9 * * 1-5"
                      className="w-full rounded-lg border border-zinc-700 bg-zinc-900 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500"
                    />
                    <p
                      id="automation-cron-help"
                      className="text-[0.6875rem] text-zinc-500"
                    >
                      5 fields in local time:{" "}
                      <code className="font-mono text-zinc-400">
                        minute hour day-of-month month day-of-week
                      </code>
                    </p>
                  </div>
                )}
              </div>

              {/* Execution Settings */}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="space-y-1.5">
                  <label
                    htmlFor="automation-workspace"
                    className="block text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Workspace
                  </label>
                  <select
                    id="automation-workspace"
                    value={draft.workspaceId}
                    onChange={(e) => {
                      const nextWsId = e.target.value;
                      const nextWs = workspaces.find((w) => w.id === nextWsId);
                      setDraft((prev) => ({
                        ...prev,
                        workspaceId: nextWsId,
                        ownerNodeId: nextWs?.owner_node_id || prev.ownerNodeId || localNodeId,
                      }));
                    }}
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
                  >
                    <option value="">None (General Chat)</option>
                    {workspaces.map((ws) => (
                      <option key={ws.id} value={ws.id}>
                        {ws.name}
                      </option>
                    ))}
                  </select>
                </div>

                <div className="space-y-1.5">
                  <label
                    htmlFor="automation-execution-mode"
                    className="block text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Execution Mode
                  </label>
                  <select
                    id="automation-execution-mode"
                    value={draft.agentMode}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        agentMode: e.target.value as ChatAgentMode,
                      }))
                    }
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
                  >
                    <option value="agent">
                      {isAndroidHostedWorkspace(
                        workspaces.find((w) => w.id === draft.workspaceId) ?? null,
                      )
                        ? "Agent (Files Only — no shell, git, or MCP)"
                        : "Agent (Full Tools)"}
                    </option>
                    <option value="plan">Plan (Read-Only)</option>
                    <option value="chat">Chat (No Tools)</option>
                  </select>
                </div>

                <div className="space-y-1.5">
                  <label
                    htmlFor="automation-thinking-level"
                    className="block text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Thinking Level
                  </label>
                  <select
                    id="automation-thinking-level"
                    value={draft.thinkingLevel}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        thinkingLevel: e.target.value as ThinkingLevel,
                      }))
                    }
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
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
                  </select>
                </div>

                <div className="space-y-1.5">
                  <label
                    htmlFor="automation-owner-node"
                    className="block text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Runs On (Owner Device)
                  </label>
                  <select
                    id="automation-owner-node"
                    value={draft.ownerNodeId || localNodeId}
                    onChange={(e) =>
                      setDraft((prev) => ({
                        ...prev,
                        ownerNodeId: e.target.value,
                      }))
                    }
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
                  >
                    <option value={localNodeId}>
                      {localDisplayName} (This Device)
                    </option>
                    {pairedPeers.map((peer) => (
                      <option key={peer.node_id} value={peer.node_id}>
                        {peer.display_name} ({peer.online ? "Online" : "Offline"})
                      </option>
                    ))}
                    {draft.ownerNodeId &&
                      draft.ownerNodeId !== localNodeId &&
                      !pairedPeers.some((p) => p.node_id === draft.ownerNodeId) && (
                        <option value={draft.ownerNodeId}>
                          {draft.ownerNodeId} (Offline)
                        </option>
                      )}
                  </select>
                  <p className="text-[0.6875rem] text-zinc-500">
                    Owns the schedule and runs inference. Any peer can edit or trigger manual runs while this device is online.
                  </p>
                </div>

                {draft.agentMode === "agent" && (
                  <>
                    <div className="space-y-1.5">
                      <label
                        htmlFor="automation-trust-profile"
                        className="block text-[0.6875rem] font-medium text-zinc-300"
                      >
                        Permissions (Trust Profile)
                      </label>
                      <select
                        id="automation-trust-profile"
                        value={draft.trustProfile}
                        onChange={(e) =>
                          setDraft((prev) => ({
                            ...prev,
                            trustProfile: e.target.value as TrustProfile | "",
                          }))
                        }
                        className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
                      >
                        <option value="">Inherit Workspace</option>
                        <option value="strict">Strict (Approve writes &amp; shell)</option>
                        <option value="standard_dev">Standard Dev (Safe local dev)</option>
                        <option value="trusted">Trusted (Autonomous)</option>
                      </select>
                      <p className="text-[0.6875rem] text-zinc-500">
                        Pinning decouples this schedule from workspace permission changes.
                      </p>
                    </div>

                    <div className="space-y-1.5">
                      <label
                        htmlFor="automation-approval-timeout"
                        className="block text-[0.6875rem] font-medium text-zinc-300"
                      >
                        Approval Timeout
                      </label>
                      <select
                        id="automation-approval-timeout"
                        value={draft.approvalTimeoutSecs}
                        onChange={(e) =>
                          setDraft((prev) => ({
                            ...prev,
                            approvalTimeoutSecs: e.target.value,
                          }))
                        }
                        className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
                      >
                        <option value="">5 minutes (Default)</option>
                        <option value="60">1 minute</option>
                        <option value="120">2 minutes</option>
                        <option value="600">10 minutes</option>
                        <option value="900">15 minutes</option>
                        <option value="0">Auto-deny immediately</option>
                      </select>
                      <p className="text-[0.6875rem] text-zinc-500">
                        Auto-denies unapproved actions after timeout so runs recover instead of hanging.
                      </p>
                    </div>
                  </>
                )}
              </div>

              {installedModels.length > 0 && (
                <div className="space-y-1.5">
                  <label
                    htmlFor="automation-model-override"
                    className="block text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Model Override (Optional)
                  </label>
                  <select
                    id="automation-model-override"
                    value={draft.modelId}
                    onChange={(e) =>
                      setDraft((prev) => ({ ...prev, modelId: e.target.value }))
                    }
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 focus:outline-none focus:border-violet-500"
                  >
                    <option value="">Use currently loaded model</option>
                    {installedModels.map((m) => (
                      <option key={m.model_id} value={m.model_id}>
                        {m.display_name} ({m.quantization})
                      </option>
                    ))}
                  </select>
                </div>
              )}

              {/* Enabled Switch */}
              <div className="flex items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-950/60 px-3.5 py-2.5">
                <div>
                  <div className="text-xs font-medium text-zinc-200">
                    Arm schedule immediately
                  </div>
                  <div className="text-[0.6875rem] text-zinc-500">
                    Paused automations can still be triggered manually.
                  </div>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={draft.enabled}
                  onClick={() =>
                    setDraft((prev) => ({ ...prev, enabled: !prev.enabled }))
                  }
                  className={`relative inline-flex h-5 w-9 items-center rounded-full border transition shrink-0 ${
                    draft.enabled
                      ? "bg-violet-500 border-violet-400"
                      : "bg-zinc-800 border-zinc-700"
                  }`}
                >
                  <span
                    className={`inline-block h-3.5 w-3.5 rounded-full bg-white transition-transform ${
                      draft.enabled ? "translate-x-4" : "translate-x-0.5"
                    }`}
                  />
                </button>
              </div>

              {/* Footer Actions */}
              <div className="pt-2 flex items-center justify-end gap-2 border-t border-zinc-800">
                <button
                  type="button"
                  onClick={() => setDrawerOpen(false)}
                  className="px-3 py-1.5 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 text-xs font-medium transition"
                >
                  Cancel
                </button>
                <button
                  type="submit"
                  disabled={busyKey === "save"}
                  className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  {busyKey === "save" && (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  )}
                  {editingId ? "Save Changes" : "Create Automation"}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </section>
  );
}
