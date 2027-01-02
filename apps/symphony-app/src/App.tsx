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
  ChevronFirst,
  ChevronRight,
  Clock,
  Cpu,
  HardDriveDownload,
  Settings,
  ShieldCheck,
  Sparkles,
  Square,
  TerminalSquare,
} from "lucide-react";
import { SymphonyMark } from "./components/ui/SymphonyMark";
import {
  abortChatGeneration,
  answerGoalQuestions,
  cancelModelDownload,
  consumePendingNotificationNavigation,
  createChatSession,
  DEFAULT_EXTERNAL_PROVIDER_POLICY,
  deleteChatSession,
  deleteExternalProvider,
  dismissGoalQuestions,
  FALLBACK_FLEET,
  FALLBACK_INVENTORY,
  FALLBACK_STATUS,
  fetchFleetOverview,
  fetchFoundationStatus,
  fetchModelsInventory,
  getExternalProviderPolicy,
  installGlobalErrorLogHandlers,
  isTauriRuntime,
  listActiveChatStreams,
  listAutomations,
  listChatMessages,
  cancelSubagent,
  listChatSessions,
  listErrorLogs,
  listExternalProviders,
  listGoalQuestions,
  listGoalSubagents,
  listGoalToolInvocations,
  listPendingApprovalGoalIds,
  listPendingQuestionGoalIds,
  listPermissionApprovals,
  listSkills,
  markAllChatsRead,
  markChatRead,
  recordErrorLog,
  resolvePermissionApproval,
  sendChatMessage,
  setExternalProviderPolicy,
  subscribeAutomationEvents,
  subscribeChatDeltas,
  subscribeChatStateEvents,
  subscribeChatTitleUpdates,
  subscribeChatToolEvents,
  subscribeErrorLogUpdates,
  subscribeNotificationNavigate,
  formatPeerExternalModelId,
  isAnyExternalModelId,
  parseExternalModelId,
  parsePeerExternalModelId,
  testExternalProvider,
  testExternalProviderDraft,
  toggleExternalProvider,
  upsertExternalProvider,
} from "./api";
import {
  type AgentMessage,
  type ChatSession,
  type ExternalProviderConfig,
  type GoalQuestion,
  type GoalQuestionAnswerInput,
  type PermissionApproval,
  type PermissionApprovalStatus,
  type ExternalProviderPolicy,
  type ExternalProviderProtocol,
  type FleetOverviewSnapshot,
  type FoundationStatus,
  type LiveStreamBlock,
  type ModelsInventorySnapshot,
  type NotificationNavigationTarget,
  type PendingAttachment,
  type QueuedPrompt,
  type SubagentRun,
  type ToolInvocationRecord,
  type ThinkingLevel,
  type UpsertExternalProviderRequest,
} from "./types";
import {
  OrchestrateView,
  type OrchestrateComposeMode,
} from "./components/OrchestrateView";
import {
  appendLiveTextDelta,
  applyLiveToolEvent,
  replayLiveStreamEvents,
} from "./orchestrateTimeline";
import { ModelsView } from "./components/ModelsView";
import { AutomateView } from "./components/AutomateView";
import { MeshView } from "./components/MeshView";
import { SkillsView } from "./components/SkillsView";
import { PermissionsView } from "./components/PermissionsView";
import { SettingsView } from "./components/SettingsView";
import {
  evaluateSharingGuardrails,
  resolveSharingMode,
  type SharingMode,
} from "./components/SharingView";
import { Banner } from "./components/ui/Banner";
import { StatusDot } from "./components/ui/Badge";
import { SegmentedControl } from "./components/ui/SegmentedControl";
import { useToast } from "./components/ui/Toast";
import { useMeshNetworkControl } from "./hooks/useMeshNetworkControl";
import { useModelsControl } from "./hooks/useModelsControl";
import { useWorkspacesControl } from "./hooks/useWorkspacesControl";
import {
  BACK_PRIORITY,
  useAndroidBackExitOverride,
  useAndroidBackHandler,
  useMediaQuery,
} from "./hooks/useAndroidBackHandler";
import {
  applyAccentToDocument,
  applyHexagonifyToDocument,
  applyPaletteToDocument,
  applyReducedMotionToDocument,
  applyTextScaleToDocument,
  applyThemeToDocument,
  loadAccentPreference,
  loadHexagonifyPreference,
  loadPalettePreference,
  loadReducedMotionPreference,
  loadTextScalePreference,
  loadThemePreference,
  resetWorkspaceLayoutStorage,
  resolveTheme,
  saveAccentPreference,
  saveHexagonifyPreference,
  savePalettePreference,
  saveReducedMotionPreference,
  saveTextScalePreference,
  saveThemePreference,
  type AccentColorPreference,
  type ColorPalettePreference,
  type ResolvedTheme,
  type TextScalePreference,
  type ThemePreference,
} from "./theme";
import {
  refreshHexagonifyInputs,
  startHexagonify,
  stopHexagonify,
} from "./hexagonify";

type NavSection =
  | "orchestrate"
  | "automate"
  | "models"
  | "skills"
  | "mesh"
  | "permissions"
  | "settings";

const SIDEBAR_COLLAPSED_STORAGE_KEY = "symphony.sidebarCollapsed";
const SIDEBAR_WIDTH_STORAGE_KEY = "symphony.sidebarWidth";
const ORCHESTRATE_RAIL_OPEN_STORAGE_KEY = "symphony.orchestrateRailOpen";
const SIDEBAR_DEFAULT_WIDTH = 272;
const SIDEBAR_MIN_WIDTH = 180;
const SIDEBAR_MAX_WIDTH = 360;
const SIDEBAR_COLLAPSED_WIDTH = 56;
const SIDEBAR_COLLAPSE_THRESHOLD = 130;
const SIDEBAR_COMPACT_STATUS_THRESHOLD = 235;
const SIDEBAR_KEYBOARD_STEP = 16;
const THINKING_LEVEL_STORAGE_KEY = "symphony.thinkingLevel";
const NEW_CHAT_STATE_KEY = "__new__";
const EMPTY_MESSAGES: AgentMessage[] = [];
const EMPTY_TOOL_INVOCATIONS: ToolInvocationRecord[] = [];
const EMPTY_LIVE_STREAM_BLOCKS: LiveStreamBlock[] = [];
const EMPTY_PENDING_ATTACHMENTS: PendingAttachment[] = [];

function loadThinkingLevel(): ThinkingLevel {
  try {
    const raw = window.localStorage.getItem(THINKING_LEVEL_STORAGE_KEY);
    if (
      raw === "auto" ||
      raw === "off" ||
      raw === "on" ||
      raw === "minimal" ||
      raw === "low" ||
      raw === "medium" ||
      raw === "high" ||
      raw === "xhigh" ||
      raw === "max"
    ) {
      return raw;
    }
  } catch {
    // ignore storage access errors
  }
  return "auto";
}

function loadSidebarCollapsed(): boolean {
  try {
    return window.localStorage.getItem(SIDEBAR_COLLAPSED_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

function clampSidebarWidth(width: number, viewportWidth?: number): number {
  const maxAllowed =
    viewportWidth != null
      ? Math.min(
          SIDEBAR_MAX_WIDTH,
          Math.max(SIDEBAR_MIN_WIDTH, viewportWidth - 360),
        )
      : SIDEBAR_MAX_WIDTH;
  return Math.round(Math.min(maxAllowed, Math.max(SIDEBAR_MIN_WIDTH, width)));
}

function loadSidebarWidth(): number {
  try {
    const raw = window.localStorage.getItem(SIDEBAR_WIDTH_STORAGE_KEY);
    if (raw != null) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed)) {
        return clampSidebarWidth(parsed);
      }
    }
  } catch {
    // Ignore storage read errors in restricted webviews.
  }
  return SIDEBAR_DEFAULT_WIDTH;
}

export default function App() {
  const [section, setSection] = useState<NavSection>("orchestrate");
  const [modelsInitialFocus, setModelsInitialFocus] = useState<
    "local" | "external"
  >("local");
  const [settingsInitialSection, setSettingsInitialSection] = useState<
    "appearance" | "notifications" | "runtime" | null
  >(null);
  const [errorLogCount, setErrorLogCount] = useState<number>(0);
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() =>
    loadSidebarCollapsed(),
  );
  const [sidebarWidth, setSidebarWidth] = useState<number>(() =>
    loadSidebarWidth(),
  );
  const [isResizingSidebar, setIsResizingSidebar] = useState<boolean>(false);
  const sidebarDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
  } | null>(null);
  const [mobileNavOpen, setMobileNavOpen] = useState<boolean>(() => {
    if (typeof window === "undefined") return false;
    return window.innerWidth < 768;
  });
  const isMobileNavViewport = useMediaQuery("(max-width: 767px)");

  useAndroidBackExitOverride(isMobileNavViewport && mobileNavOpen);
  useAndroidBackHandler(
    isMobileNavViewport && !mobileNavOpen,
    () => {
      setMobileNavOpen(true);
    },
    BACK_PRIORITY.ROOT_FALLBACK,
  );

  const persistSidebarWidth = useCallback((width: number) => {
    try {
      window.localStorage.setItem(SIDEBAR_WIDTH_STORAGE_KEY, String(width));
    } catch {
      // Ignore storage write errors in restricted webviews.
    }
  }, []);

  useEffect(() => {
    function handleWindowResize() {
      if (window.innerWidth < 768) return;
      setSidebarWidth((prev) => clampSidebarWidth(prev, window.innerWidth));
    }
    window.addEventListener("resize", handleWindowResize);
    return () => window.removeEventListener("resize", handleWindowResize);
  }, []);

  const handleSidebarResizePointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      sidebarDragRef.current = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startWidth: sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth,
      };
      setIsResizingSidebar(true);
    },
    [sidebarCollapsed, sidebarWidth],
  );

  const handleSidebarResizePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = sidebarDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      const rawWidth = drag.startWidth + (e.clientX - drag.startX);
      if (rawWidth < SIDEBAR_COLLAPSE_THRESHOLD) {
        setSidebarCollapsed(true);
      } else {
        setSidebarCollapsed(false);
        setSidebarWidth(clampSidebarWidth(rawWidth, window.innerWidth));
      }
    },
    [],
  );

  const finishSidebarResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = sidebarDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const rawWidth = drag.startWidth + (e.clientX - drag.startX);
      if (rawWidth < SIDEBAR_COLLAPSE_THRESHOLD) {
        setSidebarCollapsed(true);
      } else {
        const finalWidth = clampSidebarWidth(rawWidth, window.innerWidth);
        setSidebarCollapsed(false);
        setSidebarWidth(finalWidth);
        persistSidebarWidth(finalWidth);
      }
      sidebarDragRef.current = null;
      setIsResizingSidebar(false);
    },
    [persistSidebarWidth],
  );

  const handleSidebarResizeDoubleClick = useCallback(() => {
    const resetWidth = clampSidebarWidth(
      SIDEBAR_DEFAULT_WIDTH,
      window.innerWidth,
    );
    setSidebarCollapsed(false);
    setSidebarWidth(resetWidth);
    persistSidebarWidth(resetWidth);
  }, [persistSidebarWidth]);

  const handleSidebarResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        if (sidebarCollapsed) return;
        const nextRaw = sidebarWidth - SIDEBAR_KEYBOARD_STEP;
        if (nextRaw < SIDEBAR_MIN_WIDTH) {
          setSidebarCollapsed(true);
        } else {
          const next = clampSidebarWidth(nextRaw, window.innerWidth);
          setSidebarWidth(next);
          persistSidebarWidth(next);
        }
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        if (sidebarCollapsed) {
          const restored = clampSidebarWidth(sidebarWidth, window.innerWidth);
          setSidebarCollapsed(false);
          setSidebarWidth(restored);
          persistSidebarWidth(restored);
        } else {
          const next = clampSidebarWidth(
            sidebarWidth + SIDEBAR_KEYBOARD_STEP,
            window.innerWidth,
          );
          setSidebarWidth(next);
          persistSidebarWidth(next);
        }
      } else if (e.key === "Home" || e.key === "0") {
        e.preventDefault();
        const resetWidth = clampSidebarWidth(
          SIDEBAR_DEFAULT_WIDTH,
          window.innerWidth,
        );
        setSidebarCollapsed(false);
        setSidebarWidth(resetWidth);
        persistSidebarWidth(resetWidth);
      }
    },
    [persistSidebarWidth, sidebarCollapsed, sidebarWidth],
  );

  useEffect(() => {
    try {
      window.localStorage.setItem(
        SIDEBAR_COLLAPSED_STORAGE_KEY,
        String(sidebarCollapsed),
      );
    } catch {
      // Ignore storage write errors in restricted webviews.
    }
  }, [sidebarCollapsed]);
  const [themePreference, setThemePreference] = useState<ThemePreference>(() =>
    loadThemePreference(),
  );
  const [resolvedTheme, setResolvedTheme] = useState<ResolvedTheme>(() =>
    resolveTheme(loadThemePreference()),
  );
  const [accentPreference, setAccentPreference] =
    useState<AccentColorPreference>(() => loadAccentPreference());
  const [palettePreference, setPalettePreference] =
    useState<ColorPalettePreference>(() => loadPalettePreference());
  const [textScalePreference, setTextScalePreference] =
    useState<TextScalePreference>(() => loadTextScalePreference());
  const [reducedMotion, setReducedMotion] = useState<boolean>(() =>
    loadReducedMotionPreference(),
  );
  const [hexagonify, setHexagonify] = useState<boolean>(() =>
    loadHexagonifyPreference(),
  );

  useEffect(() => {
    saveAccentPreference(accentPreference);
    applyAccentToDocument(accentPreference);
    refreshHexagonifyInputs();
  }, [accentPreference]);

  useEffect(() => {
    savePalettePreference(palettePreference);
    applyPaletteToDocument(palettePreference);
    refreshHexagonifyInputs();
  }, [palettePreference]);

  useEffect(() => {
    saveTextScalePreference(textScalePreference);
    applyTextScaleToDocument(textScalePreference);
  }, [textScalePreference]);

  useEffect(() => {
    saveReducedMotionPreference(reducedMotion);
    applyReducedMotionToDocument(reducedMotion);
  }, [reducedMotion]);

  useEffect(() => {
    saveHexagonifyPreference(hexagonify);
    applyHexagonifyToDocument(hexagonify);
    if (hexagonify) {
      startHexagonify();
    } else {
      stopHexagonify();
    }
    return () => {
      stopHexagonify();
    };
  }, [hexagonify]);

  useEffect(() => {
    saveThemePreference(themePreference);
    setResolvedTheme(applyThemeToDocument(themePreference));
    refreshHexagonifyInputs();

    if (
      themePreference !== "auto" ||
      typeof window === "undefined" ||
      typeof window.matchMedia !== "function"
    ) {
      return;
    }

    const mediaQuery = window.matchMedia("(prefers-color-scheme: light)");
    const handleChange = () => {
      setResolvedTheme(applyThemeToDocument("auto"));
    };

    mediaQuery.addEventListener("change", handleChange);
    return () => mediaQuery.removeEventListener("change", handleChange);
  }, [themePreference]);
  const [status, setStatus] = useState<FoundationStatus>(FALLBACK_STATUS);
  const [fleet, setFleet] = useState<FleetOverviewSnapshot>(FALLBACK_FLEET);
  const [inventory, setInventory] =
    useState<ModelsInventorySnapshot>(FALLBACK_INVENTORY);
  const toast = useToast();
  const lastErrorToastIdRef = useRef<string | null>(null);
  const lastSuccessToastIdRef = useRef<string | null>(null);

  const setBannerError = useCallback(
    (next: string | null) => {
      if (next && next.trim()) {
        lastErrorToastIdRef.current = toast.error(next);
        void recordErrorLog({
          level: "error",
          source: "ui",
          message: next,
        });
      } else if (lastErrorToastIdRef.current) {
        toast.dismiss(lastErrorToastIdRef.current);
        lastErrorToastIdRef.current = null;
      }
    },
    [toast],
  );

  const setBannerSuccess = useCallback(
    (next: string | null) => {
      if (next && next.trim()) {
        lastSuccessToastIdRef.current = toast.success(next);
      } else if (lastSuccessToastIdRef.current) {
        toast.dismiss(lastSuccessToastIdRef.current);
        lastSuccessToastIdRef.current = null;
      }
    },
    [toast],
  );

  const [externalProviders, setExternalProviders] = useState<
    ExternalProviderConfig[]
  >([]);
  const [externalProviderPolicy, setExternalProviderPolicyState] =
    useState<ExternalProviderPolicy>(DEFAULT_EXTERNAL_PROVIDER_POLICY);
  const [busyProviderId, setBusyProviderId] = useState<string | null>(null);
  const [isTestingAllProviders, setIsTestingAllProviders] =
    useState<boolean>(false);

  const refreshExternalProviders = useCallback(async () => {
    try {
      const [list, pol] = await Promise.all([
        listExternalProviders(),
        getExternalProviderPolicy(),
      ]);
      setExternalProviders(list);
      setExternalProviderPolicyState(pol);
    } catch {
      // ignore initial load failures in non-Tauri preview
    }
  }, []);

  useEffect(() => {
    void refreshExternalProviders();
  }, [refreshExternalProviders]);

  const handleUpsertExternalProvider = useCallback(
    async (
      req: UpsertExternalProviderRequest,
    ): Promise<ExternalProviderConfig | null> => {
      setBannerError(null);
      try {
        const saved = await upsertExternalProvider(req);
        await refreshExternalProviders();
        setBannerSuccess(`Saved provider "${saved.name}".`);
        return saved;
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
        return null;
      }
    },
    [refreshExternalProviders, setBannerError],
  );

  const handleDeleteExternalProvider = useCallback(
    async (providerId: string) => {
      setBusyProviderId(providerId);
      setBannerError(null);
      try {
        await deleteExternalProvider(providerId);
        await refreshExternalProviders();
        setBannerSuccess("Removed external provider and cleared its local key.");
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusyProviderId(null);
      }
    },
    [refreshExternalProviders, setBannerError],
  );

  const handleToggleExternalProvider = useCallback(
    async (providerId: string, enabled: boolean) => {
      setBusyProviderId(providerId);
      setBannerError(null);
      try {
        await toggleExternalProvider(providerId, enabled);
        await refreshExternalProviders();
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusyProviderId(null);
      }
    },
    [refreshExternalProviders, setBannerError],
  );

  const handleTestExternalProvider = useCallback(
    async (providerId: string) => {
      setBusyProviderId(providerId);
      setBannerError(null);
      try {
        const res = await testExternalProvider(providerId);
        await refreshExternalProviders();
        if (res.result.ok) {
          setBannerSuccess(
            `Verified in ${res.result.latency_ms} ms (${res.result.discovered_models.length} models discovered).`,
          );
        } else {
          setBannerError(res.result.error || "Provider connection test failed.");
        }
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      } finally {
        setBusyProviderId(null);
      }
    },
    [refreshExternalProviders, setBannerError],
  );

  const handleTestAllExternalProviders = useCallback(async () => {
    setIsTestingAllProviders(true);
    setBannerError(null);
    try {
      const enabled = externalProviders.filter((p) => p.enabled);
      await Promise.all(enabled.map((p) => testExternalProvider(p.id)));
      await refreshExternalProviders();
      setBannerSuccess("Connection check complete for active providers.");
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    } finally {
      setIsTestingAllProviders(false);
    }
  }, [externalProviders, refreshExternalProviders, setBannerError]);

  const handleTestExternalProviderDraft = useCallback(
    async (args: {
      protocol: ExternalProviderProtocol;
      baseUrl: string;
      apiKey?: string | null;
      existingProviderId?: string | null;
    }) => testExternalProviderDraft(args),
    [],
  );

  const handleUpdateExternalProviderPolicy = useCallback(
    async (next: ExternalProviderPolicy) => {
      setBannerError(null);
      try {
        const saved = await setExternalProviderPolicy(next);
        setExternalProviderPolicyState(saved);
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    },
    [setBannerError],
  );

  useEffect(() => {
    installGlobalErrorLogHandlers();
    let active = true;
    const refreshErrorCount = () => {
      void listErrorLogs()
        .then((list) => {
          if (active) setErrorLogCount(list.length);
        })
        .catch(() => {});
    };
    refreshErrorCount();
    const unsub = subscribeErrorLogUpdates(refreshErrorCount);
    return () => {
      active = false;
      unsub();
    };
  }, []);

  useEffect(() => {
    if (section === "settings") {
      void listErrorLogs()
        .then((list) => setErrorLogCount(list.length))
        .catch(() => {});
    }
  }, [section]);

  const [sessions, setSessions] = useState<ChatSession[]>([]);
  const [activeGoalId, setActiveGoalId] = useState<string | null>(null);
  const [messagesByGoal, setMessagesByGoal] = useState<
    Record<string, AgentMessage[]>
  >({});
  const [toolInvocationsByGoal, setToolInvocationsByGoal] = useState<
    Record<string, ToolInvocationRecord[]>
  >({});
  const [questionsByGoal, setQuestionsByGoal] = useState<
    Record<string, GoalQuestion[]>
  >({});
  const [pendingQuestionGoalIds, setPendingQuestionGoalIds] = useState<
    Record<string, boolean>
  >({});
  const [answeringQuestionsGoalIds, setAnsweringQuestionsGoalIds] = useState<
    Record<string, boolean>
  >({});
  const [approvalsByGoal, setApprovalsByGoal] = useState<
    Record<string, PermissionApproval[]>
  >({});
  const [subagentsByGoal, setSubagentsByGoal] = useState<
    Record<string, SubagentRun[]>
  >({});
  const [pendingApprovalGoalIds, setPendingApprovalGoalIds] = useState<
    Record<string, boolean>
  >({});
  const [resolvingApprovalGoalIds, setResolvingApprovalGoalIds] = useState<
    Record<string, boolean>
  >({});
  const [bundleSyncNonceByGoal, setBundleSyncNonceByGoal] = useState<
    Record<string, number>
  >({});
  const [liveStreamBlocksByGoal, setLiveStreamBlocksByGoal] = useState<
    Record<string, LiveStreamBlock[]>
  >({});
  const [defaultSelectedModelId, setDefaultSelectedModelId] =
    useState<string>("");
  const [selectedModelByGoal, setSelectedModelByGoal] = useState<
    Record<string, string>
  >({});
  const selectedModelByGoalRef = useRef<Record<string, string>>({});
  selectedModelByGoalRef.current = selectedModelByGoal;
  const [defaultTargetNodeId, setDefaultTargetNodeId] =
    useState<string>("auto");
  const [targetNodeByGoal, setTargetNodeByGoal] = useState<
    Record<string, string>
  >({});
  const [promptInputByGoal, setPromptInputByGoal] = useState<
    Record<string, string>
  >({});
  const [pendingAttachmentsByGoal, setPendingAttachmentsByGoal] = useState<
    Record<string, PendingAttachment[]>
  >({});
  const [generatingGoalIds, setGeneratingGoalIds] = useState<
    Record<string, boolean>
  >({});
  const [unreadGoalIds, setUnreadGoalIds] = useState<Record<string, boolean>>(
    {},
  );
  const unreadGoalIdsRef = useRef<Record<string, boolean>>({});
  const [chatErrorByGoal, setChatErrorByGoal] = useState<
    Record<string, string>
  >({});

  const persistGoalRead = useCallback((goalId: string) => {
    if (pendingDeleteGoalIdsRef.current.has(goalId)) return;
    void markChatRead(goalId)
      .then((readAt) => {
        if (!readAt) return;
        setSessions((prev) =>
          prev.map((s) =>
            s.id === goalId
              ? { ...s, last_read_at: readAt, is_unread: false }
              : s,
          ),
        );
      })
      .catch(() => {});
  }, []);

  const markGoalUnreadIfBackground = useCallback(
    (goalId: string) => {
      if (pendingDeleteGoalIdsRef.current.has(goalId)) {
        return;
      }
      if (activeGoalRef.current === goalId) {
        persistGoalRead(goalId);
        return;
      }
      setUnreadGoalIds((prev) => {
        if (prev[goalId]) return prev;
        const next = { ...prev, [goalId]: true };
        unreadGoalIdsRef.current = next;
        return next;
      });
    },
    [persistGoalRead],
  );

  const clearGoalUnread = useCallback(
    (goalId: string) => {
      const wasUnread = Boolean(unreadGoalIdsRef.current[goalId]);
      setUnreadGoalIds((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        unreadGoalIdsRef.current = next;
        return next;
      });
      if (wasUnread && !pendingDeleteGoalIdsRef.current.has(goalId)) {
        setSessions((prev) =>
          prev.map((s) =>
            s.id === goalId && s.is_unread ? { ...s, is_unread: false } : s,
          ),
        );
        persistGoalRead(goalId);
      }
    },
    [persistGoalRead],
  );

  const clearAllUnread = useCallback(() => {
    unreadGoalIdsRef.current = {};
    setUnreadGoalIds((prev) => (Object.keys(prev).length === 0 ? prev : {}));
    setSessions((prev) =>
      prev.some((s) => s.is_unread)
        ? prev.map((s) => (s.is_unread ? { ...s, is_unread: false } : s))
        : prev,
    );
    void markAllChatsRead()
      .then((count) => {
        if (count > 0) {
          void refreshSessionsRef.current();
        }
      })
      .catch(() => {});
  }, []);
  const [lastTurnTpsByGoal, setLastTurnTpsByGoal] = useState<
    Record<string, number>
  >({});
  const [lastRoutedLabelByGoal, setLastRoutedLabelByGoal] = useState<
    Record<string, string>
  >({});
  const [defaultComposeMode, setDefaultComposeMode] =
    useState<OrchestrateComposeMode>("agent");
  const [composeModeByGoal, setComposeModeByGoal] = useState<
    Record<string, OrchestrateComposeMode>
  >({});
  const [defaultThinkingLevel, setDefaultThinkingLevel] =
    useState<ThinkingLevel>(loadThinkingLevel);
  const [thinkingLevelByGoal, setThinkingLevelByGoal] = useState<
    Record<string, ThinkingLevel>
  >({});

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeGoalId) ?? null,
    [sessions, activeGoalId],
  );

  const syncedTargetNodeId = useMemo(() => {
    const raw = activeSession?.last_target_node_id?.trim();
    if (!raw) return undefined;
    if (raw === "auto") return "auto";
    if (raw === "local" || (status.node_id && raw === status.node_id)) {
      return "local";
    }
    if (fleet.paired_peers.some((p) => p.node_id === raw)) {
      return raw;
    }
    return "auto";
  }, [
    activeSession?.last_target_node_id,
    status.node_id,
    fleet.paired_peers,
  ]);

  const syncedComposeMode = useMemo<OrchestrateComposeMode | undefined>(() => {
    const raw = activeSession?.last_mode?.trim().toLowerCase();
    if (raw === "agent" || raw === "plan" || raw === "chat") return raw;
    return undefined;
  }, [activeSession?.last_mode]);

  const syncedThinkingLevel = useMemo<ThinkingLevel | undefined>(() => {
    const raw = activeSession?.last_thinking_level?.trim().toLowerCase();
    switch (raw) {
      case "auto":
      case "off":
      case "on":
      case "minimal":
      case "low":
      case "medium":
      case "high":
      case "xhigh":
      case "max":
        return raw;
      default:
        return undefined;
    }
  }, [activeSession?.last_thinking_level]);

  const syncedModelId = useMemo(() => {
    const raw = activeSession?.last_model_id?.trim();
    if (!raw) return undefined;
    const parsedPeerExt = parsePeerExternalModelId(raw);
    if (parsedPeerExt) {
      if (parsedPeerExt.peerNodeId === status.node_id) {
        const hasLocal = externalProviders.some(
          (p) => p.enabled && p.id === parsedPeerExt.providerId,
        );
        return hasLocal
          ? `provider:${parsedPeerExt.providerId}:${parsedPeerExt.modelId}`
          : undefined;
      }
      const peerHasModel = fleet.paired_peers.some(
        (peer) =>
          peer.online &&
          peer.node_id === parsedPeerExt.peerNodeId &&
          (peer.shared_external_providers ?? []).some(
            (p) =>
              p.id === parsedPeerExt.providerId &&
              p.models.some(
                (m) =>
                  m.id === parsedPeerExt.modelId &&
                  m.enabled &&
                  m.available !== false,
              ),
          ),
      );
      return peerHasModel ? raw : undefined;
    }
    const parsedExt = parseExternalModelId(raw);
    if (parsedExt) {
      if (
        externalProviders.some(
          (p) => p.enabled && p.id === parsedExt.providerId,
        )
      ) {
        return raw;
      }
      const matchingPeer = fleet.paired_peers.find(
        (peer) =>
          peer.online &&
          (peer.shared_external_providers ?? []).some(
            (p) =>
              p.id === parsedExt.providerId &&
              p.models.some(
                (m) =>
                  m.id === parsedExt.modelId &&
                  m.enabled &&
                  m.available !== false,
              ),
          ),
      );
      if (matchingPeer) {
        return formatPeerExternalModelId(
          matchingPeer.node_id,
          parsedExt.providerId,
          parsedExt.modelId,
        );
      }
      return undefined;
    }
    if (
      inventory.supervisor.loaded_model_id === raw ||
      inventory.installed.some((m) => m.model_id === raw)
    ) {
      return raw;
    }
    return undefined;
  }, [
    activeSession?.last_model_id,
    externalProviders,
    fleet.paired_peers,
    inventory.installed,
    inventory.supervisor.loaded_model_id,
    status.node_id,
  ]);

  const activeChatKey = activeGoalId ?? NEW_CHAT_STATE_KEY;
  const messages =
    (activeGoalId ? messagesByGoal[activeGoalId] : undefined) ?? EMPTY_MESSAGES;
  const toolInvocations =
    (activeGoalId ? toolInvocationsByGoal[activeGoalId] : undefined) ??
    EMPTY_TOOL_INVOCATIONS;
  const liveStreamBlocks =
    (activeGoalId ? liveStreamBlocksByGoal[activeGoalId] : undefined) ??
    EMPTY_LIVE_STREAM_BLOCKS;
  const promptInput = promptInputByGoal[activeChatKey] ?? "";
  const pendingAttachments =
    pendingAttachmentsByGoal[activeChatKey] ?? EMPTY_PENDING_ATTACHMENTS;
  const targetNodeId =
    (activeGoalId ? targetNodeByGoal[activeGoalId] : undefined) ??
    syncedTargetNodeId ??
    defaultTargetNodeId;
  const composeMode =
    (activeGoalId ? composeModeByGoal[activeGoalId] : undefined) ??
    syncedComposeMode ??
    defaultComposeMode;
  const thinkingLevel =
    (activeGoalId ? thinkingLevelByGoal[activeGoalId] : undefined) ??
    syncedThinkingLevel ??
    defaultThinkingLevel;
  const selectedModelId =
    (activeGoalId ? selectedModelByGoal[activeGoalId] : undefined) ??
    syncedModelId ??
    defaultSelectedModelId;
  const activeChatError =
    (activeGoalId ? chatErrorByGoal[activeGoalId] : undefined) ?? null;
  const activeChatTps =
    (activeGoalId ? lastTurnTpsByGoal[activeGoalId] : undefined) ?? null;
  const lastRoutedLabel =
    (activeGoalId ? lastRoutedLabelByGoal[activeGoalId] : undefined) ?? null;
  const isGenerating = Boolean(activeGoalId && generatingGoalIds[activeGoalId]);
  const isAnyGenerating = Object.keys(generatingGoalIds).length > 0;
  const [lastTurnTps, setLastTurnTps] = useState<number | null>(null);
  const [orchestrateRailOpen, setOrchestrateRailOpen] = useState<boolean>(
    () => {
      try {
        return (
          window.localStorage.getItem(ORCHESTRATE_RAIL_OPEN_STORAGE_KEY) !==
          "false"
        );
      } catch {
        return true;
      }
    },
  );
  useEffect(() => {
    try {
      window.localStorage.setItem(
        ORCHESTRATE_RAIL_OPEN_STORAGE_KEY,
        String(orchestrateRailOpen),
      );
    } catch {
      // Ignore storage write errors in restricted webviews.
    }
  }, [orchestrateRailOpen]);

  const setPromptInput = useCallback(
    (next: string | ((prev: string) => string)) => {
      const key = activeGoalRef.current ?? NEW_CHAT_STATE_KEY;
      setPromptInputByGoal((prev) => {
        const current = prev[key] ?? "";
        const resolved = typeof next === "function" ? next(current) : next;
        if (resolved === current) return prev;
        if (!resolved) {
          if (!(key in prev)) return prev;
          const copy = { ...prev };
          delete copy[key];
          return copy;
        }
        return { ...prev, [key]: resolved };
      });
    },
    [],
  );

  const setSelectedModelId = useCallback(
    (value: string | ((prev: string) => string)) => {
      const gid = activeGoalRef.current;
      if (typeof value === "function") {
        setDefaultSelectedModelId((prevDefault) => {
          const cur = gid
            ? (selectedModelByGoalRef.current[gid] ?? prevDefault)
            : prevDefault;
          const next = value(cur);
          if (gid) {
            setSelectedModelByGoal((prev) =>
              prev[gid] === next ? prev : { ...prev, [gid]: next },
            );
          }
          return next;
        });
        return;
      }
      setDefaultSelectedModelId(value);
      if (gid) {
        setSelectedModelByGoal((prev) =>
          prev[gid] === value ? prev : { ...prev, [gid]: value },
        );
      }
    },
    [],
  );

  const setComposeMode = useCallback((mode: OrchestrateComposeMode) => {
    setDefaultComposeMode(mode);
    const gid = activeGoalRef.current;
    if (gid) {
      setComposeModeByGoal((prev) =>
        prev[gid] === mode ? prev : { ...prev, [gid]: mode },
      );
    }
  }, []);

  const setTargetNodeId = useCallback((id: string) => {
    setDefaultTargetNodeId(id);
    const gid = activeGoalRef.current;
    if (gid) {
      setTargetNodeByGoal((prev) =>
        prev[gid] === id ? prev : { ...prev, [gid]: id },
      );
    }
  }, []);

  const setThinkingLevel = useCallback((level: ThinkingLevel) => {
    setDefaultThinkingLevel(level);
    const gid = activeGoalRef.current;
    if (gid) {
      setThinkingLevelByGoal((prev) =>
        prev[gid] === level ? prev : { ...prev, [gid]: level },
      );
    }
    try {
      window.localStorage.setItem(THINKING_LEVEL_STORAGE_KEY, level);
    } catch {
      // ignore storage access errors
    }
  }, []);
  const [routePopoverOpen, setRoutePopoverOpen] = useState(false);
  const [modelPopoverOpen, setModelPopoverOpen] = useState(false);

  const [skillsCount, setSkillsCount] = useState<number | null>(null);
  const [permissionRulesCount, setPermissionRulesCount] = useState<
    number | null
  >(null);
  const [automationsSummary, setAutomationsSummary] = useState<{
    total: number;
    active: number;
    running: number;
  }>({ total: 0, active: 0, running: 0 });

  useEffect(() => {
    let active = true;
    const loadSummary = async () => {
      try {
        const list = await listAutomations(status.daemon_port);
        if (!active) return;
        setAutomationsSummary({
          total: list.length,
          active: list.filter((a) => a.enabled).length,
          running: list.filter((a) => a.is_running).length,
        });
      } catch {
        // Ignore transient startup errors before embedded daemon binds.
      }
    };
    void loadSummary();
    let unlisten: (() => void) | null = null;
    void subscribeAutomationEvents(() => {
      if (active) void loadSummary();
    }).then((fn) => {
      if (active) unlisten = fn;
      else fn();
    });
    return () => {
      active = false;
      if (unlisten) unlisten();
    };
  }, [status.daemon_port]);

  const [queuedPromptsByGoal, setQueuedPromptsByGoal] = useState<
    Record<string, QueuedPrompt[]>
  >({});

  const composerControlsRef = useRef<HTMLDivElement | null>(null);
  const promptTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const pendingPromptFocusRef = useRef<boolean>(false);
  const [promptFocusSeq, setPromptFocusSeq] = useState(0);
  const activeGoalRef = useRef<string | null>(null);
  activeGoalRef.current = activeGoalId;
  const generatingGoalIdsRef = useRef<Record<string, boolean>>({});
  generatingGoalIdsRef.current = generatingGoalIds;
  const queuedPromptsByGoalRef = useRef<Record<string, QueuedPrompt[]>>({});
  queuedPromptsByGoalRef.current = queuedPromptsByGoal;
  const abortedGoalIdsRef = useRef<Set<string>>(new Set());
  const locallyInitiatedGoalsRef = useRef<Set<string>>(new Set());
  const dispatchSeqByGoalRef = useRef<Map<string, number>>(new Map());
  const inFlightDispatchByGoalRef = useRef<Map<string, Promise<void>>>(
    new Map(),
  );
  const recentlyFinishedGoalAtRef = useRef<Map<string, number>>(new Map());
  const daemonPortRef = useRef<number>(status.daemon_port);
  daemonPortRef.current = status.daemon_port;
  const sessionsEpochRef = useRef<number>(0);
  const pendingDeleteGoalIdsRef = useRef<Set<string>>(new Set());
  const refreshSessionsRef = useRef<() => Promise<void>>(async () => {});

  const isAndroidHost =
    status.os === "android" ||
    status.platform === "android" ||
    status.android_runtime != null;
  const canCreateProjects = !isAndroidHost;

  const refreshAll = useCallback(async () => {
    try {
      const [st, inv, fl] = await Promise.all([
        fetchFoundationStatus(),
        fetchModelsInventory(),
        fetchFleetOverview(),
      ]);
      setStatus(st);
      setInventory(inv);
      setFleet(fl);
      if (inv.supervisor.loaded_model_id) {
        setDefaultSelectedModelId(
          (prev) => prev || inv.supervisor.loaded_model_id!,
        );
      } else if (inv.installed.length > 0) {
        setDefaultSelectedModelId((prev) => prev || inv.installed[0].model_id);
      }
    } catch (err) {
      console.error("Failed refreshing Symphony state:", err);
      void recordErrorLog({
        level: "warn",
        source: "ui::sync",
        message: "Failed refreshing Symphony state",
        details: String(err),
      });
    }
  }, []);

  const invokeRefreshSessions = useCallback(
    () => refreshSessionsRef.current(),
    [],
  );

  const {
    projects,
    expandedProjectIds,
    setExpandedProjectIds,
    activeProjectId,
    setActiveProjectId,
    projectAddMode,
    setProjectAddMode,
    manualFolderPath,
    setManualFolderPath,
    isProjectBusy,
    mobileProjectsOpen,
    setMobileProjectsOpen,
    refreshProjects,
    toggleProjectExpanded,
    handleSelectProjectFolder,
    handleAddManualFolder,
    handleRemoveProject,
  } = useWorkspacesControl({
    canCreateProjects,
    status,
    fleet,
    sessions,
    activeSession,
    setActiveGoalId,
    setBannerError,
    setBannerSuccess,
    refreshAll,
    refreshSessions: invokeRefreshSessions,
  });

  const refreshSessions = useCallback(async () => {
    const reqEpoch = sessionsEpochRef.current;
    try {
      const [list, pendingQGoalIds, pendingAGoalIds] = await Promise.all([
        listChatSessions(),
        listPendingQuestionGoalIds().catch(() => [] as string[]),
        listPendingApprovalGoalIds().catch(() => [] as string[]),
      ]);
      if (reqEpoch !== sessionsEpochRef.current) return;
      const filtered = list.filter(
        (s) => !pendingDeleteGoalIdsRef.current.has(s.id),
      );
      const effectiveActiveId =
        activeGoalRef.current &&
        filtered.some((s) => s.id === activeGoalRef.current)
          ? activeGoalRef.current
          : (filtered[0]?.id ?? null);
      const nextUnread: Record<string, boolean> = {};
      let shouldMarkActiveRead = false;
      for (const s of filtered) {
        if (!s.is_unread) continue;
        if (s.id === effectiveActiveId) {
          shouldMarkActiveRead = true;
        } else {
          nextUnread[s.id] = true;
        }
      }
      unreadGoalIdsRef.current = nextUnread;
      setUnreadGoalIds(nextUnread);
      setSessions(
        shouldMarkActiveRead && effectiveActiveId
          ? filtered.map((s) =>
              s.id === effectiveActiveId ? { ...s, is_unread: false } : s,
            )
          : filtered,
      );
      if (shouldMarkActiveRead && effectiveActiveId) {
        persistGoalRead(effectiveActiveId);
      }
      setPendingQuestionGoalIds(() => {
        const next: Record<string, boolean> = {};
        for (const gid of pendingQGoalIds) {
          if (!pendingDeleteGoalIdsRef.current.has(gid)) {
            next[gid] = true;
          }
        }
        return next;
      });
      setPendingApprovalGoalIds(() => {
        const next: Record<string, boolean> = {};
        for (const gid of pendingAGoalIds) {
          if (!pendingDeleteGoalIdsRef.current.has(gid)) {
            next[gid] = true;
          }
        }
        return next;
      });
      if (
        activeGoalRef.current &&
        !filtered.some((s) => s.id === activeGoalRef.current)
      ) {
        const next = filtered[0] ?? null;
        setActiveGoalId(next?.id ?? null);
        if (next?.workspace_id) {
          setActiveProjectId(next.workspace_id);
        }
      } else if (!activeGoalRef.current && filtered.length > 0) {
        setActiveGoalId(filtered[0].id);
        if (filtered[0].workspace_id) {
          setActiveProjectId(filtered[0].workspace_id);
          setExpandedProjectIds((prev) => ({
            ...prev,
            [filtered[0].workspace_id!]: true,
          }));
        }
      }
    } catch (err) {
      console.error("Failed loading chat sessions:", err);
      void recordErrorLog({
        level: "warn",
        source: "ui::sync",
        message: "Failed loading chat sessions",
        details: String(err),
      });
    }
  }, [persistGoalRead, setActiveProjectId, setExpandedProjectIds]);
  refreshSessionsRef.current = refreshSessions;

  const {
    isModelBusy,
    customUrl,
    setCustomUrl,
    customName,
    setCustomName,
    customSha256,
    setCustomSha256,
    localGgufPath,
    setLocalGgufPath,
    handleLoadModel,
    handleUnloadModel,
    handleUpdateInferenceSettings,
    handleSetModelContextOverride,
    handleUpdateEngineConfig,
    handleSetModelInferenceOverride,
    handleCatalogDownload,
    handleCustomCatalogDownload,
    handleDeleteCustomCatalogEntry,
    handleCustomDownload,
    handleImportLocal,
    handlePickAndImportLocal,
    handleDeleteModel,
  } = useModelsControl({
    selectedModelId,
    setSelectedModelId,
    setBannerError,
    refreshAll,
  });

  const {
    wizardTab,
    setWizardTab,
    pairingPanelOpen,
    setPairingPanelOpen,
    pairing,
    pairingNowMs,
    isMeshBusy,
    isServiceBusy,
    joinEndpoint,
    setJoinEndpoint,
    joinPin,
    setJoinPin,
    joinExpectedFp,
    setJoinExpectedFp,
    joinQrUri,
    setJoinQrUri,
    hostSyncScope,
    setHostSyncScope,
    joinSyncScope,
    setJoinSyncScope,
    staticPeerInput,
    setStaticPeerInput,
    copiedDeviceField,
    handleCopyDeviceField,
    handlePatchIdlePolicy,
    handleTriggerFastYield,
    handleGeneratePairing,
    handleJoinByPin,
    handleJoinByQrUri,
    handleSetPeerSyncScope,
    handleSyncFleet,
    handleRemovePeer,
    handleAddStaticPeer,
    handleRemoveStaticPeer,
    handleToggleAutostart,
    handleSaveDisplayName,
    handleDetectDisplayName,
    handleToggleAndroidFgs,
    handleRequestDozeExemption,
  } = useMeshNetworkControl({
    isNetworkSectionActive: section === "mesh",
    status,
    setStatus,
    fleet,
    setFleet,
    defaultTargetNodeId,
    setDefaultTargetNodeId,
    setTargetNodeByGoal,
    setBannerError,
    setBannerSuccess,
    refreshAll,
    refreshProjects,
    refreshSessions,
  });

  const handleOpenAutomationRunInOrchestrate = useCallback(
    async (goalId: string, workspaceId: string | null) => {
      try {
        const refreshed = await listChatSessions();
        setSessions(refreshed);
      } catch {
        // Keep existing sessions list if refresh fails.
      }
      if (workspaceId) {
        setActiveProjectId(workspaceId);
        setExpandedProjectIds((prev) => ({ ...prev, [workspaceId]: true }));
      }
      setActiveGoalId(goalId);
      setSection("orchestrate");
    },
    [setActiveProjectId, setExpandedProjectIds],
  );

  const handleNotificationNavigate = useCallback(
    async (target: NotificationNavigationTarget) => {
      setMobileNavOpen(false);
      if (target.section === "orchestrate" && target.goal_id) {
        let workspaceId: string | null = null;
        try {
          const refreshed = await listChatSessions();
          setSessions(refreshed);
          const matched = refreshed.find((s) => s.id === target.goal_id);
          workspaceId = matched?.workspace_id ?? null;
        } catch {
          // Keep existing sessions list if refresh fails.
        }
        await handleOpenAutomationRunInOrchestrate(target.goal_id, workspaceId);
        return;
      }
      if (target.section === "automate") {
        setSection("automate");
        return;
      }
      if (target.section === "models") {
        setModelsInitialFocus("local");
        setSection("models");
        return;
      }
      if (target.section === "settings") {
        setSettingsInitialSection("notifications");
        setSection("settings");
      }
    },
    [handleOpenAutomationRunInOrchestrate],
  );

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void consumePendingNotificationNavigation()
      .then((pending) => {
        if (active && pending) {
          void handleNotificationNavigate(pending);
        }
      })
      .catch(() => {});
    void subscribeNotificationNavigate((target) => {
      if (active) {
        void handleNotificationNavigate(target);
      }
    })
      .then((fn) => {
        if (!active) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});
    return () => {
      active = false;
      unlisten?.();
    };
  }, [handleNotificationNavigate]);

  const refreshGoalHistory = useCallback(async (goalId: string) => {
    if (pendingDeleteGoalIdsRef.current.has(goalId)) return;
    try {
      const [
        fetchedMessages,
        fetchedTools,
        fetchedQuestions,
        fetchedApprovals,
        fetchedSubagents,
      ] = await Promise.all([
        listChatMessages(goalId),
        isTauriRuntime()
          ? listGoalToolInvocations(daemonPortRef.current, goalId).catch(
              () => [] as ToolInvocationRecord[],
            )
          : Promise.resolve([] as ToolInvocationRecord[]),
        listGoalQuestions(goalId).catch(() => [] as GoalQuestion[]),
        listPermissionApprovals(goalId).catch(
          () => [] as PermissionApproval[],
        ),
        listGoalSubagents(goalId).catch(() => [] as SubagentRun[]),
      ]);
      if (!pendingDeleteGoalIdsRef.current.has(goalId)) {
        setApprovalsByGoal((prev) => ({ ...prev, [goalId]: fetchedApprovals }));
        setSubagentsByGoal((prev) => ({ ...prev, [goalId]: fetchedSubagents }));
        const hasPendingApprovals = fetchedApprovals.some(
          (a) => a.status === "pending",
        );
        setPendingApprovalGoalIds((prev) => {
          if (hasPendingApprovals)
            return prev[goalId] ? prev : { ...prev, [goalId]: true };
          if (!(goalId in prev)) return prev;
          const next = { ...prev };
          delete next[goalId];
          return next;
        });
      }
      if (
        !pendingDeleteGoalIdsRef.current.has(goalId) &&
        !generatingGoalIdsRef.current[goalId]
      ) {
        setMessagesByGoal((prev) => ({ ...prev, [goalId]: fetchedMessages }));
        setToolInvocationsByGoal((prev) => ({
          ...prev,
          [goalId]: fetchedTools,
        }));
        setQuestionsByGoal((prev) => ({ ...prev, [goalId]: fetchedQuestions }));
        const hasPending = fetchedQuestions.some((q) => q.status === "pending");
        setPendingQuestionGoalIds((prev) => {
          if (hasPending) return prev[goalId] ? prev : { ...prev, [goalId]: true };
          if (!(goalId in prev)) return prev;
          const next = { ...prev };
          delete next[goalId];
          return next;
        });
      }
    } catch (err) {
      console.error("Failed loading goal history:", err);
      void recordErrorLog({
        level: "warn",
        source: "ui::sync",
        message: "Failed loading goal history",
        details: String(err),
      });
    }
  }, []);

  const hydrateActiveChatStreams = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const streams = await listActiveChatStreams();
      const activeIds = new Set(streams.map((s) => s.goal_id));

      // Prune aborted markers once the backend confirms the stream is gone.
      for (const gid of Array.from(abortedGoalIdsRef.current)) {
        if (!activeIds.has(gid) && !locallyInitiatedGoalsRef.current.has(gid)) {
          abortedGoalIdsRef.current.delete(gid);
        }
      }

      // Hydrate any in-flight remote turns not yet tracked locally (e.g. opened Orchestrate mid-turn).
      for (const snap of streams) {
        if (
          pendingDeleteGoalIdsRef.current.has(snap.goal_id) ||
          abortedGoalIdsRef.current.has(snap.goal_id)
        ) {
          continue;
        }
        if (!locallyInitiatedGoalsRef.current.has(snap.goal_id)) {
          recentlyFinishedGoalAtRef.current.delete(snap.goal_id);
          const alreadyTracked = Boolean(generatingGoalIdsRef.current[snap.goal_id]);
          if (!alreadyTracked) {
            generatingGoalIdsRef.current = {
              ...generatingGoalIdsRef.current,
              [snap.goal_id]: true,
            };
            setGeneratingGoalIds((prev) =>
              prev[snap.goal_id] ? prev : { ...prev, [snap.goal_id]: true },
            );
            setLiveStreamBlocksByGoal((prev) => ({
              ...prev,
              [snap.goal_id]: replayLiveStreamEvents(snap.events),
            }));
            // Load the pre-turn persisted messages once so the initiating user prompt is visible above the stream.
            listChatMessages(snap.goal_id)
              .then((fetched) => {
                if (!pendingDeleteGoalIdsRef.current.has(snap.goal_id)) {
                  setMessagesByGoal((prev) =>
                    prev[snap.goal_id]?.length ? prev : { ...prev, [snap.goal_id]: fetched },
                  );
                }
              })
              .catch(() => {});
          }
        }
      }

      // Clear any remote-initiated goals that finished since our last snapshot.
      const finishedRemoteGoals: string[] = [];
      for (const gid of Object.keys(generatingGoalIdsRef.current)) {
        if (!locallyInitiatedGoalsRef.current.has(gid) && !activeIds.has(gid)) {
          finishedRemoteGoals.push(gid);
        }
      }
      if (finishedRemoteGoals.length > 0) {
        const nowMs = Date.now();
        const nextGen = { ...generatingGoalIdsRef.current };
        for (const gid of finishedRemoteGoals) {
          delete nextGen[gid];
          recentlyFinishedGoalAtRef.current.set(gid, nowMs);
          markGoalUnreadIfBackground(gid);
        }
        generatingGoalIdsRef.current = nextGen;
        setGeneratingGoalIds((prev) => {
          const next = { ...prev };
          let changed = false;
          for (const gid of finishedRemoteGoals) {
            if (gid in next) {
              delete next[gid];
              changed = true;
            }
          }
          return changed ? next : prev;
        });
        setLiveStreamBlocksByGoal((prev) => {
          const next = { ...prev };
          let changed = false;
          for (const gid of finishedRemoteGoals) {
            if (gid in next) {
              delete next[gid];
              changed = true;
            }
          }
          return changed ? next : prev;
        });
        for (const gid of finishedRemoteGoals) {
          void refreshGoalHistory(gid);
        }
      }
    } catch (err) {
      console.error("Failed hydrating active chat streams:", err);
      void recordErrorLog({
        level: "warn",
        source: "ui::sync",
        message: "Failed hydrating active chat streams",
        details: String(err),
      });
    }
  }, [refreshGoalHistory]);

  useEffect(() => {
    void refreshAll();
    void refreshProjects();
    void refreshSessions();
    void hydrateActiveChatStreams();
    listSkills(daemonPortRef.current, null)
      .then((list) => setSkillsCount(list.length))
      .catch(() => {});
  }, [refreshAll, refreshProjects, refreshSessions, hydrateActiveChatStreams]);

  // Re-hydrate live synced chat state whenever visiting Orchestrate so it's always up to date immediately.
  useEffect(() => {
    if (section === "orchestrate") {
      void refreshSessions();
      void hydrateActiveChatStreams();
    }
  }, [section, refreshSessions, hydrateActiveChatStreams]);

  // Load messages and synced tool invocations whenever activeGoalId changes
  useEffect(() => {
    if (!activeGoalId) {
      return;
    }
    // Preserve in-flight optimistic user message and pre-turn baseline while streaming;
    // liveStreamBlocksByGoal holds the active turn's streamed text and tool calls.
    if (generatingGoalIdsRef.current[activeGoalId]) {
      return;
    }
    let cancelled = false;
    const targetGoal = activeGoalId;
    listChatMessages(targetGoal)
      .then((fetched) => {
        if (!cancelled && !generatingGoalIdsRef.current[targetGoal]) {
          setMessagesByGoal((prev) => ({ ...prev, [targetGoal]: fetched }));
        }
      })
      .catch((err) => {
        console.error("Failed loading messages:", err);
        void recordErrorLog({
          level: "warn",
          source: "ui::sync",
          message: "Failed loading messages",
          details: String(err),
        });
      });
    if (isTauriRuntime()) {
      listGoalToolInvocations(status.daemon_port, targetGoal)
        .then((fetched) => {
          if (!cancelled && !generatingGoalIdsRef.current[targetGoal]) {
            setToolInvocationsByGoal((prev) => ({
              ...prev,
              [targetGoal]: fetched,
            }));
          }
        })
        .catch((err) => {
          console.error("Failed loading tool invocations:", err);
          void recordErrorLog({
            level: "warn",
            source: "ui::sync",
            message: "Failed loading tool invocations",
            details: String(err),
          });
        });
      listGoalQuestions(targetGoal)
        .then((fetched) => {
          if (!cancelled && !generatingGoalIdsRef.current[targetGoal]) {
            setQuestionsByGoal((prev) => ({
              ...prev,
              [targetGoal]: fetched,
            }));
            const hasPending = fetched.some((q) => q.status === "pending");
            setPendingQuestionGoalIds((prev) => {
              if (hasPending) {
                return prev[targetGoal] ? prev : { ...prev, [targetGoal]: true };
              }
              if (!(targetGoal in prev)) return prev;
              const next = { ...prev };
              delete next[targetGoal];
              return next;
            });
          }
        })
        .catch(() => {});
      listPermissionApprovals(targetGoal)
        .then((fetched) => {
          if (!cancelled) {
            setApprovalsByGoal((prev) => ({
              ...prev,
              [targetGoal]: fetched,
            }));
            const hasPending = fetched.some((a) => a.status === "pending");
            setPendingApprovalGoalIds((prev) => {
              if (hasPending) {
                return prev[targetGoal] ? prev : { ...prev, [targetGoal]: true };
              }
              if (!(targetGoal in prev)) return prev;
              const next = { ...prev };
              delete next[targetGoal];
              return next;
            });
          }
        })
        .catch(() => {});
      listGoalSubagents(targetGoal)
        .then((fetched) => {
          if (!cancelled) {
            setSubagentsByGoal((prev) => ({
              ...prev,
              [targetGoal]: fetched,
            }));
          }
        })
        .catch(() => {});
    } else {
      setToolInvocationsByGoal((prev) =>
        targetGoal in prev ? prev : { ...prev, [targetGoal]: [] },
      );
      setQuestionsByGoal((prev) =>
        targetGoal in prev ? prev : { ...prev, [targetGoal]: [] },
      );
    }
    return () => {
      cancelled = true;
    };
  }, [activeGoalId, status.daemon_port]);

  // Subscribe to live streaming deltas, tool events, chat state sync, and LLM-generated titles from Tauri IPC
  useEffect(() => {
    let cancelled = false;
    let unlistenDelta: (() => void) | null = null;
    let unlistenTitle: (() => void) | null = null;
    let unlistenTool: (() => void) | null = null;
    let unlistenState: (() => void) | null = null;

    const isStaleTrailingEvent = (goalId: string) => {
      if (abortedGoalIdsRef.current.has(goalId)) return true;
      if (generatingGoalIdsRef.current[goalId]) return false;
      const finishedAt = recentlyFinishedGoalAtRef.current.get(goalId);
      return finishedAt != null && Date.now() - finishedAt < 5_000;
    };

    const markGoalGeneratingIfRemote = (goalId: string) => {
      if (pendingDeleteGoalIdsRef.current.has(goalId)) return;
      if (!generatingGoalIdsRef.current[goalId]) {
        generatingGoalIdsRef.current = {
          ...generatingGoalIdsRef.current,
          [goalId]: true,
        };
        setGeneratingGoalIds((prev) =>
          prev[goalId] ? prev : { ...prev, [goalId]: true },
        );
      }
    };

    subscribeChatDeltas((payload) => {
      if (
        cancelled ||
        pendingDeleteGoalIdsRef.current.has(payload.goal_id) ||
        isStaleTrailingEvent(payload.goal_id)
      ) {
        return;
      }
      markGoalGeneratingIfRemote(payload.goal_id);
      setLiveStreamBlocksByGoal((prev) => ({
        ...prev,
        [payload.goal_id]: appendLiveTextDelta(
          prev[payload.goal_id] ?? [],
          payload.delta,
        ),
      }));
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlistenDelta = fn;
      }
    });
    subscribeChatTitleUpdates((payload) => {
      if (!cancelled && payload.title.trim()) {
        setSessions((prev) =>
          prev.map((s) =>
            s.id === payload.goal_id ? { ...s, title: payload.title } : s,
          ),
        );
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlistenTitle = fn;
      }
    });
    subscribeChatToolEvents((payload) => {
      if (
        cancelled ||
        pendingDeleteGoalIdsRef.current.has(payload.goal_id) ||
        isStaleTrailingEvent(payload.goal_id)
      ) {
        return;
      }
      markGoalGeneratingIfRemote(payload.goal_id);
      if (payload.kind === "subagent_started") {
        setSubagentsByGoal((prev) => {
          const list = prev[payload.goal_id] ?? [];
          if (list.some((s) => s.id === payload.subagent_id)) return prev;
          const nextRun: SubagentRun = {
            id: payload.subagent_id,
            parent_goal_id: payload.goal_id,
            role: payload.role,
            task: payload.task,
            mode: payload.mode,
            route_label: payload.route_label,
            model_id: payload.model_id ?? null,
            status: "running",
            turns_used: 0,
            tokens_generated: 0,
            duration_ms: 0,
            summary_output: null,
            modified_files: [],
            trace: [],
            created_at: new Date().toISOString(),
            completed_at: null,
          };
          return { ...prev, [payload.goal_id]: [...list, nextRun] };
        });
        return;
      }
      if (payload.kind === "subagent_progress") {
        setSubagentsByGoal((prev) => {
          const list = prev[payload.goal_id] ?? [];
          return {
            ...prev,
            [payload.goal_id]: list.map((s) => {
              if (s.id !== payload.subagent_id) return s;
              const nextTrace = [...s.trace];
              if (payload.active_tool) {
                const alreadyRunning =
                  nextTrace.length > 0 &&
                  nextTrace[nextTrace.length - 1].tool_name ===
                    payload.active_tool &&
                  nextTrace[nextTrace.length - 1].status === "running";
                if (!alreadyRunning) {
                  nextTrace.push({
                    tool_name: payload.active_tool,
                    args_summary: payload.active_args_summary ?? "",
                    status:
                      payload.status === "paused_approval"
                        ? "paused"
                        : "running",
                    duration_ms: null,
                  });
                }
              }
              return {
                ...s,
                status: payload.status,
                turns_used: Math.max(s.turns_used, payload.turns_used),
                duration_ms: payload.duration_ms,
                trace: nextTrace,
              };
            }),
          };
        });
        return;
      }
      if (payload.kind === "subagent_completed") {
        setSubagentsByGoal((prev) => {
          const list = prev[payload.goal_id] ?? [];
          return {
            ...prev,
            [payload.goal_id]: list.map((s) =>
              s.id === payload.subagent_id
                ? {
                    ...s,
                    status: payload.status,
                    turns_used: payload.turns_used,
                    tokens_generated: payload.tokens_generated,
                    duration_ms: payload.duration_ms,
                    summary_output: payload.output_preview,
                    modified_files: payload.modified_files,
                    completed_at: new Date().toISOString(),
                  }
                : s,
            ),
          };
        });
        void listGoalSubagents(payload.goal_id)
          .then((fresh) => {
            if (!cancelled) {
              setSubagentsByGoal((prev) => ({
                ...prev,
                [payload.goal_id]: fresh,
              }));
            }
          })
          .catch(() => {});
        return;
      }
      setLiveStreamBlocksByGoal((prev) => ({
        ...prev,
        [payload.goal_id]: applyLiveToolEvent(
          prev[payload.goal_id] ?? [],
          payload,
        ),
      }));
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlistenTool = fn;
      }
    });
    subscribeChatStateEvents((payload) => {
      if (cancelled || pendingDeleteGoalIdsRef.current.has(payload.goal_id)) {
        return;
      }
      const gid = payload.goal_id;
      if (payload.kind === "turn_started") {
        abortedGoalIdsRef.current.delete(gid);
        recentlyFinishedGoalAtRef.current.delete(gid);
        if (!locallyInitiatedGoalsRef.current.has(gid)) {
          generatingGoalIdsRef.current = {
            ...generatingGoalIdsRef.current,
            [gid]: true,
          };
          setGeneratingGoalIds((prev) => ({ ...prev, [gid]: true }));
          setLiveStreamBlocksByGoal((prev) => ({ ...prev, [gid]: [] }));
          void refreshSessions();
          listChatMessages(gid)
            .then((fetched) => {
              if (!cancelled && !pendingDeleteGoalIdsRef.current.has(gid)) {
                setMessagesByGoal((prev) => ({ ...prev, [gid]: fetched }));
              }
            })
            .catch(() => {});
        }
      } else if (payload.kind === "read_state_updated") {
        setUnreadGoalIds((prev) => {
          if (!(gid in prev)) return prev;
          const next = { ...prev };
          delete next[gid];
          unreadGoalIdsRef.current = next;
          return next;
        });
        setSessions((prev) =>
          prev.map((s) =>
            s.id === gid
              ? { ...s, is_unread: false, last_read_at: payload.last_read_at }
              : s,
          ),
        );
      } else if (payload.kind === "bundle_synced") {
        setBundleSyncNonceByGoal((prev) => ({
          ...prev,
          [gid]: (prev[gid] ?? 0) + 1,
        }));
        void refreshSessions();
        if (!generatingGoalIdsRef.current[gid]) {
          void refreshGoalHistory(gid);
        } else if (isTauriRuntime()) {
          listPermissionApprovals(gid)
            .then((fetched) => {
              if (!cancelled && !pendingDeleteGoalIdsRef.current.has(gid)) {
                setApprovalsByGoal((prev) => ({ ...prev, [gid]: fetched }));
                const hasPending = fetched.some((a) => a.status === "pending");
                setPendingApprovalGoalIds((prev) => {
                  if (hasPending)
                    return prev[gid] ? prev : { ...prev, [gid]: true };
                  if (!(gid in prev)) return prev;
                  const next = { ...prev };
                  delete next[gid];
                  return next;
                });
              }
            })
            .catch(() => {});
          listGoalSubagents(gid)
            .then((fetched) => {
              if (!cancelled && !pendingDeleteGoalIdsRef.current.has(gid)) {
                setSubagentsByGoal((prev) => ({ ...prev, [gid]: fetched }));
              }
            })
            .catch(() => {});
        }
      } else if (payload.kind === "turn_finished") {
        recentlyFinishedGoalAtRef.current.set(gid, Date.now());
        const trimmedErr = payload.error?.trim() ?? "";
        const normalizedErr = trimmedErr.toLowerCase();
        const isCancelledErr =
          normalizedErr === "generation cancelled" ||
          normalizedErr.endsWith(": generation cancelled");
        if (trimmedErr && !isCancelledErr) {
          void recordErrorLog({
            level: "error",
            source: "chat",
            message: payload.error!,
            details: `goal_id=${gid}`,
          });
        }
        if (!locallyInitiatedGoalsRef.current.has(gid)) {
          const wasTracked = Boolean(generatingGoalIdsRef.current[gid]);
          const nextGen = { ...generatingGoalIdsRef.current };
          delete nextGen[gid];
          generatingGoalIdsRef.current = nextGen;
          setGeneratingGoalIds((prev) => {
            if (!(gid in prev)) return prev;
            const next = { ...prev };
            delete next[gid];
            return next;
          });
          setLiveStreamBlocksByGoal((prev) => {
            if (!(gid in prev)) return prev;
            const next = { ...prev };
            delete next[gid];
            return next;
          });
          if (trimmedErr && !isCancelledErr) {
            setChatErrorByGoal((prev) => ({ ...prev, [gid]: trimmedErr }));
          } else if (wasTracked && !isCancelledErr) {
            markGoalUnreadIfBackground(gid);
          }
          void refreshGoalHistory(gid);
          void refreshSessions();
        }
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlistenState = fn;
      }
    });
    return () => {
      cancelled = true;
      if (unlistenDelta) unlistenDelta();
      if (unlistenTitle) unlistenTitle();
      if (unlistenTool) unlistenTool();
      if (unlistenState) unlistenState();
    };
  }, [refreshGoalHistory, refreshSessions]);

  const hasActiveDownloads = useMemo(
    () =>
      inventory.downloads.some(
        (d) =>
          d.state === "resolving_metadata" ||
          d.state === "downloading" ||
          d.state === "verifying_sha256",
      ),
    [inventory.downloads],
  );

  useEffect(() => {
    if (!isTauriRuntime()) return;
    const intervalMs = hasActiveDownloads ? 1100 : 3500;
    const runRefreshTick = () => {
      void refreshAll();
      void refreshProjects();
      void refreshSessions();
      void hydrateActiveChatStreams();
      const polledGoalId = activeGoalRef.current;
      if (polledGoalId && !generatingGoalIdsRef.current[polledGoalId]) {
        void refreshGoalHistory(polledGoalId);
      }
    };
    const timer = window.setInterval(() => {
      if (document.hidden) return;
      runRefreshTick();
    }, intervalMs);
    const handleVisibilityChange = () => {
      if (!document.hidden) {
        runRefreshTick();
      }
    };
    document.addEventListener("visibilitychange", handleVisibilityChange);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
    };
  }, [
    hasActiveDownloads,
    refreshAll,
    refreshProjects,
    refreshSessions,
    hydrateActiveChatStreams,
    refreshGoalHistory,
  ]);

  useAndroidBackHandler(
    routePopoverOpen || modelPopoverOpen,
    () => {
      setRoutePopoverOpen(false);
      setModelPopoverOpen(false);
    },
    BACK_PRIORITY.POPOVER,
  );

  useEffect(() => {
    if (!routePopoverOpen && !modelPopoverOpen) return;
    function handlePointerDown(e: MouseEvent) {
      if (
        composerControlsRef.current &&
        !composerControlsRef.current.contains(e.target as Node)
      ) {
        setRoutePopoverOpen(false);
        setModelPopoverOpen(false);
      }
    }
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setRoutePopoverOpen(false);
        setModelPopoverOpen(false);
      }
    }
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [routePopoverOpen, modelPopoverOpen]);

  useEffect(() => {
    if (!pendingPromptFocusRef.current || section !== "orchestrate") return;
    const textarea = promptTextareaRef.current;
    if (!textarea) return;
    pendingPromptFocusRef.current = false;
    textarea.focus();
  }, [promptFocusSeq, section]);

  const nodeDisplayLookup = useMemo(() => {
    const map = new Map<string, string>();
    map.set(status.node_id, `${status.display_name} (Local)`);
    for (const p of fleet.paired_peers) {
      map.set(p.node_id, p.display_name);
    }
    return map;
  }, [status.node_id, status.display_name, fleet.paired_peers]);

  const onlineInferencePeers = useMemo(
    () =>
      fleet.paired_peers.filter(
        (p) =>
          p.online &&
          p.manifest?.compute.share_enabled &&
          p.manifest.capabilities.includes("inference"),
      ),
    [fleet.paired_peers],
  );

  const canServeRemotely = onlineInferencePeers.length > 0;
  const electedConductor =
    fleet.elected_conductor ?? status.elected_conductor ?? null;

  const clearGoalGeneratingState = useCallback((goalId: string) => {
    recentlyFinishedGoalAtRef.current.set(goalId, Date.now());
    const nextGen = { ...generatingGoalIdsRef.current };
    delete nextGen[goalId];
    generatingGoalIdsRef.current = nextGen;
    setGeneratingGoalIds((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setLiveStreamBlocksByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
  }, []);

  const handleSelectActiveGoal = useCallback(
    (goalId: string | null) => {
      setRoutePopoverOpen(false);
      setModelPopoverOpen(false);
      setActiveGoalId(goalId);
      if (goalId) {
        clearGoalUnread(goalId);
      }
    },
    [clearGoalUnread],
  );

  useEffect(() => {
    if (activeGoalId) {
      clearGoalUnread(activeGoalId);
    }
  }, [activeGoalId, clearGoalUnread]);

  async function handleCreateSession(
    projectId?: string | null,
    options?: {
      composeMode?: OrchestrateComposeMode;
      initialPrompt?: string;
    },
  ) {
    try {
      setBannerError(null);
      setRoutePopoverOpen(false);
      setModelPopoverOpen(false);
      sessionsEpochRef.current += 1;
      const targetProjectId =
        projectId !== undefined ? projectId : activeProjectId;
      const created = await createChatSession("New Chat", targetProjectId);
      sessionsEpochRef.current += 1;
      setSessions((prev) => [
        created,
        ...prev.filter((s) => s.id !== created.id),
      ]);
      setMessagesByGoal((prev) => ({ ...prev, [created.id]: [] }));
      setToolInvocationsByGoal((prev) => ({ ...prev, [created.id]: [] }));
      setLiveStreamBlocksByGoal((prev) => ({ ...prev, [created.id]: [] }));
      if (options?.composeMode) {
        const mode = options.composeMode;
        setComposeModeByGoal((prev) => ({ ...prev, [created.id]: mode }));
      }
      if (options?.initialPrompt !== undefined) {
        const prompt = options.initialPrompt;
        setPromptInputByGoal((prev) => ({ ...prev, [created.id]: prompt }));
      }
      setActiveGoalId(created.id);
      if (targetProjectId) {
        setActiveProjectId(targetProjectId);
        setExpandedProjectIds((prev) => ({
          ...prev,
          [targetProjectId]: true,
        }));
      }
      setMobileProjectsOpen(false);
      pendingPromptFocusRef.current = true;
      setPromptFocusSeq((n) => n + 1);
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleDeleteSession(goalId: string) {
    if (pendingDeleteGoalIdsRef.current.has(goalId)) return;
    setBannerError(null);
    sessionsEpochRef.current += 1;
    pendingDeleteGoalIdsRef.current.add(goalId);
    if (generatingGoalIdsRef.current[goalId]) {
      void abortChatGeneration(goalId);
    }

    let nextGoalId: string | null | undefined;
    let nextProjectId: string | null | undefined;
    setSessions((prev) => {
      const deleted = prev.find((s) => s.id === goalId) ?? null;
      const remaining = prev.filter((s) => s.id !== goalId);
      if (activeGoalRef.current === goalId) {
        const sameProjectNext = deleted?.workspace_id
          ? remaining.find((s) => s.workspace_id === deleted.workspace_id)
          : null;
        const fallback = sameProjectNext ?? remaining[0] ?? null;
        nextGoalId = fallback?.id ?? null;
        nextProjectId = fallback?.workspace_id ?? null;
      }
      return remaining;
    });

    setMessagesByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setToolInvocationsByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    clearGoalGeneratingState(goalId);
    clearGoalUnread(goalId);
    setQueuedPromptsByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      queuedPromptsByGoalRef.current = next;
      return next;
    });
    setPromptInputByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setPendingAttachmentsByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setComposeModeByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setSelectedModelByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setTargetNodeByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setThinkingLevelByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setChatErrorByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setLastTurnTpsByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setLastRoutedLabelByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    locallyInitiatedGoalsRef.current.delete(goalId);
    dispatchSeqByGoalRef.current.delete(goalId);
    inFlightDispatchByGoalRef.current.delete(goalId);
    recentlyFinishedGoalAtRef.current.delete(goalId);
    abortedGoalIdsRef.current.delete(goalId);

    if (nextGoalId !== undefined) {
      setActiveGoalId(nextGoalId);
      if (nextProjectId) {
        setActiveProjectId(nextProjectId);
      }
    }

    try {
      await deleteChatSession(goalId);
      sessionsEpochRef.current += 1;
      pendingDeleteGoalIdsRef.current.delete(goalId);
      if (isTauriRuntime()) {
        await Promise.all([refreshSessions(), refreshAll()]);
      }
    } catch (err) {
      pendingDeleteGoalIdsRef.current.delete(goalId);
      setBannerError(String(err));
      if (isTauriRuntime()) {
        await refreshSessions();
      }
    }
  }

  function enqueuePromptForGoal(goalId: string, text: string) {
    const item: QueuedPrompt = {
      id: `queued-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      text,
      composeMode,
      targetNodeId,
      thinkingLevel,
      createdAt: Date.now(),
    };
    setQueuedPromptsByGoal((prev) => {
      const next = {
        ...prev,
        [goalId]: [...(prev[goalId] ?? []), item],
      };
      queuedPromptsByGoalRef.current = next;
      return next;
    });
  }

  function handleRemoveQueuedPrompt(goalId: string, itemId: string) {
    setQueuedPromptsByGoal((prev) => {
      const existing = prev[goalId];
      if (!existing) return prev;
      const filtered = existing.filter((q) => q.id !== itemId);
      const next = { ...prev };
      if (filtered.length === 0) {
        delete next[goalId];
      } else {
        next[goalId] = filtered;
      }
      queuedPromptsByGoalRef.current = next;
      return next;
    });
  }

  function handleEditQueuedPrompt(goalId: string, itemId: string) {
    const existing = queuedPromptsByGoalRef.current[goalId];
    const item = existing?.find((q) => q.id === itemId);
    if (!item) return;
    handleRemoveQueuedPrompt(goalId, itemId);
    setPromptInput((prev) =>
      prev.trim() ? `${prev.trimEnd()}\n${item.text}` : item.text,
    );
    setComposeMode(item.composeMode);
    setTargetNodeId(item.targetNodeId);
    setThinkingLevel(item.thinkingLevel);
  }

  function handleClearQueuedPrompts(goalId: string) {
    setQueuedPromptsByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      queuedPromptsByGoalRef.current = next;
      return next;
    });
  }

  function prependQueuedPromptForGoal(goalId: string, item: QueuedPrompt) {
    setQueuedPromptsByGoal((prev) => {
      const next = {
        ...prev,
        [goalId]: [item, ...(prev[goalId] ?? [])],
      };
      queuedPromptsByGoalRef.current = next;
      return next;
    });
  }

  function popNextQueuedPrompt(goalId: string): QueuedPrompt | null {
    const list = queuedPromptsByGoalRef.current[goalId];
    if (!list || list.length === 0) return null;
    const [head, ...rest] = list;
    const nextMap = { ...queuedPromptsByGoalRef.current };
    if (rest.length === 0) {
      delete nextMap[goalId];
    } else {
      nextMap[goalId] = rest;
    }
    queuedPromptsByGoalRef.current = nextMap;
    setQueuedPromptsByGoal(nextMap);
    return head;
  }

  function takeQueuedPromptById(
    goalId: string,
    itemId: string,
  ): QueuedPrompt | null {
    const list = queuedPromptsByGoalRef.current[goalId];
    if (!list || list.length === 0) return null;
    const idx = list.findIndex((q) => q.id === itemId);
    if (idx === -1) return null;
    const item = list[idx];
    const rest = [...list.slice(0, idx), ...list.slice(idx + 1)];
    const nextMap = { ...queuedPromptsByGoalRef.current };
    if (rest.length === 0) {
      delete nextMap[goalId];
    } else {
      nextMap[goalId] = rest;
    }
    queuedPromptsByGoalRef.current = nextMap;
    setQueuedPromptsByGoal(nextMap);
    return item;
  }

  async function dispatchChatPrompt(
    initialGoalId: string | null,
    text: string,
    opts?: {
      composeMode?: "chat" | "plan" | "agent";
      targetNodeId?: string;
      thinkingLevel?: ThinkingLevel;
      attachments?: PendingAttachment[];
      clearInput?: boolean;
    },
  ) {
    const requestedMode = opts?.composeMode ?? composeMode;
    const effectiveMode: OrchestrateComposeMode = requestedMode;
    const effectiveTargetNode = opts?.targetNodeId ?? targetNodeId;
    const effectiveThinking = opts?.thinkingLevel ?? thinkingLevel;
    const effectiveAttachments = opts?.attachments ?? [];
    const draftKey = initialGoalId ?? NEW_CHAT_STATE_KEY;

    setBannerError(null);
    setBannerSuccess(null);
    if (initialGoalId) {
      setChatErrorByGoal((prev) => {
        if (!(initialGoalId in prev)) return prev;
        const next = { ...prev };
        delete next[initialGoalId];
        return next;
      });
    }
    setRoutePopoverOpen(false);
    setModelPopoverOpen(false);

    let targetGoalId: string | null = initialGoalId;
    let turnSeq: number | null = null;
    let turnSettled: Promise<void> | null = null;
    let resolveTurn: () => void = () => {};
    try {
      if (!targetGoalId) {
        const initialTitle = isTauriRuntime()
          ? "New Chat"
          : text.length > 44
            ? `${text.slice(0, 44)}…`
            : text;
        const targetProjectId = activeProjectId ?? projects[0]?.id ?? null;
        sessionsEpochRef.current += 1;
        const created = await createChatSession(initialTitle, targetProjectId);
        sessionsEpochRef.current += 1;
        setSessions((prev) => [
          created,
          ...prev.filter((s) => s.id !== created.id),
        ]);
        setMessagesByGoal((prev) => ({ ...prev, [created.id]: [] }));
        setToolInvocationsByGoal((prev) => ({ ...prev, [created.id]: [] }));
        setComposeModeByGoal((prev) => ({ ...prev, [created.id]: effectiveMode }));
        if (selectedModelId) {
          setSelectedModelByGoal((prev) => ({
            ...prev,
            [created.id]: selectedModelId,
          }));
        }
        setTargetNodeByGoal((prev) => ({
          ...prev,
          [created.id]: effectiveTargetNode,
        }));
        setThinkingLevelByGoal((prev) => ({
          ...prev,
          [created.id]: effectiveThinking,
        }));
        if (activeGoalRef.current === null) {
          setActiveGoalId(created.id);
        }
        if (targetProjectId) {
          setActiveProjectId(targetProjectId);
          setExpandedProjectIds((prev) => ({
            ...prev,
            [targetProjectId]: true,
          }));
        }
        targetGoalId = created.id;
      }

      const goalId = targetGoalId;
      turnSeq = (dispatchSeqByGoalRef.current.get(goalId) ?? 0) + 1;
      dispatchSeqByGoalRef.current.set(goalId, turnSeq);
      turnSettled = new Promise<void>((resolve) => {
        resolveTurn = resolve;
      });
      inFlightDispatchByGoalRef.current.set(goalId, turnSettled);
      abortedGoalIdsRef.current.delete(goalId);
      const optimisticUser: AgentMessage = {
        id: `optimistic-${Date.now()}`,
        goal_id: goalId,
        task_id: null,
        sender_role: "user",
        sender_node_id: status.node_id,
        content: text,
        attachments: effectiveAttachments.map((att) => ({
          id: att.localId,
          filename: att.filename,
          mime_type: att.mimeType,
          kind: att.kind,
          size_bytes: att.sizeBytes,
          sha256: "",
          text_preview: null,
        })),
        created_at: new Date().toISOString(),
      };
      setMessagesByGoal((prev) => ({
        ...prev,
        [goalId]: [...(prev[goalId] ?? []), optimisticUser],
      }));
      if (opts?.clearInput) {
        setPromptInputByGoal((prev) => {
          if (!(draftKey in prev)) return prev;
          const next = { ...prev };
          delete next[draftKey];
          return next;
        });
        setPendingAttachmentsByGoal((prev) => {
          if (!(draftKey in prev)) return prev;
          const next = { ...prev };
          delete next[draftKey];
          return next;
        });
      }
      setLiveStreamBlocksByGoal((prev) => ({ ...prev, [goalId]: [] }));
      recentlyFinishedGoalAtRef.current.delete(goalId);
      locallyInitiatedGoalsRef.current.add(goalId);
      generatingGoalIdsRef.current = {
        ...generatingGoalIdsRef.current,
        [goalId]: true,
      };
      setGeneratingGoalIds((prev) => ({ ...prev, [goalId]: true }));

      if (!isTauriRuntime()) {
        const demoReply: AgentMessage = {
          id: `demo-${Date.now()}`,
          goal_id: goalId,
          task_id: null,
          sender_role: "conductor",
          sender_node_id: status.node_id,
          content:
            "Running in browser preview mode. Launch via Tauri (`npx tauri dev` or bundled `.app`) to stream tokens locally or across your mTLS 1.3 LAN mesh.",
          created_at: new Date().toISOString(),
        };
        setMessagesByGoal((prev) => ({
          ...prev,
          [goalId]: [...(prev[goalId] ?? []), demoReply],
        }));
        return;
      }

      // Send `selectedModelId` hint for external providers or local execution when models are installed.
      const isRemoteExplicit =
        effectiveTargetNode !== "auto" &&
        effectiveTargetNode !== "local" &&
        effectiveTargetNode !== status.node_id;
      const isExternalSelected = isAnyExternalModelId(selectedModelId);
      const modelHint = isExternalSelected
        ? selectedModelId
        : isRemoteExplicit
          ? null
          : inventory.installed.length > 0
            ? selectedModelId || null
            : null;

      const turn = await sendChatMessage(
        goalId,
        text,
        modelHint,
        effectiveTargetNode,
        effectiveMode,
        effectiveThinking,
        effectiveAttachments.map((att) => att.input),
      );
      if (dispatchSeqByGoalRef.current.get(goalId) !== turnSeq) {
        return;
      }
      const persistedTarget =
        effectiveTargetNode === "local"
          ? status.node_id || "auto"
          : effectiveTargetNode || "auto";
      const persistedModel = modelHint || turn.model_id || null;
      setSessions((prev) =>
        prev.map((s) =>
          s.id === goalId
            ? {
                ...s,
                last_mode: effectiveMode,
                last_model_id: persistedModel ?? s.last_model_id ?? null,
                last_thinking_level: effectiveThinking,
                last_target_node_id: persistedTarget,
              }
            : s,
        ),
      );
      setComposeModeByGoal((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
      setSelectedModelByGoal((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
      setThinkingLevelByGoal((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
      setTargetNodeByGoal((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
      setLastTurnTps(turn.tok_per_sec);
      setLastTurnTpsByGoal((prev) => ({ ...prev, [goalId]: turn.tok_per_sec }));
      if (turn.routed_display_name) {
        setLastRoutedLabelByGoal((prev) => ({
          ...prev,
          [goalId]: `${turn.routed_display_name} · ${turn.model_id}`,
        }));
      }
      if (!pendingDeleteGoalIdsRef.current.has(goalId)) {
        const [
          freshMessages,
          freshTools,
          freshQuestions,
          freshApprovals,
          freshSubagents,
        ] = await Promise.all([
          listChatMessages(goalId),
          listGoalToolInvocations(status.daemon_port, goalId).catch(
            () => [] as ToolInvocationRecord[],
          ),
          listGoalQuestions(goalId).catch(() => [] as GoalQuestion[]),
          listPermissionApprovals(goalId).catch(
            () => [] as PermissionApproval[],
          ),
          listGoalSubagents(goalId).catch(() => [] as SubagentRun[]),
        ]);
        if (
          !pendingDeleteGoalIdsRef.current.has(goalId) &&
          dispatchSeqByGoalRef.current.get(goalId) === turnSeq
        ) {
          setMessagesByGoal((prev) => ({ ...prev, [goalId]: freshMessages }));
          setToolInvocationsByGoal((prev) => ({ ...prev, [goalId]: freshTools }));
          setQuestionsByGoal((prev) => ({ ...prev, [goalId]: freshQuestions }));
          const hasPending = freshQuestions.some((q) => q.status === "pending");
          setPendingQuestionGoalIds((prev) => {
            if (hasPending) return prev[goalId] ? prev : { ...prev, [goalId]: true };
            if (!(goalId in prev)) return prev;
            const next = { ...prev };
            delete next[goalId];
            return next;
          });
          setApprovalsByGoal((prev) => ({ ...prev, [goalId]: freshApprovals }));
          setSubagentsByGoal((prev) => ({ ...prev, [goalId]: freshSubagents }));
          const hasPendingApprovals = freshApprovals.some(
            (a) => a.status === "pending",
          );
          setPendingApprovalGoalIds((prev) => {
            if (hasPendingApprovals)
              return prev[goalId] ? prev : { ...prev, [goalId]: true };
            if (!(goalId in prev)) return prev;
            const next = { ...prev };
            delete next[goalId];
            return next;
          });
        }
      }
      if (dispatchSeqByGoalRef.current.get(goalId) !== turnSeq) {
        return;
      }
      // Clear the streaming indicator as soon as persisted messages are loaded,
      // before awaiting background status/fleet refresh.
      locallyInitiatedGoalsRef.current.delete(goalId);
      clearGoalGeneratingState(goalId);
      markGoalUnreadIfBackground(goalId);
      await refreshAll();
    } catch (err) {
      const isCurrentTurn =
        !targetGoalId ||
        turnSeq === null ||
        dispatchSeqByGoalRef.current.get(targetGoalId) === turnSeq;
      if (!isCurrentTurn) {
        return;
      }
      const wasUserAborted = Boolean(
        targetGoalId && abortedGoalIdsRef.current.has(targetGoalId),
      );
      if (wasUserAborted && targetGoalId) {
        void refreshGoalHistory(targetGoalId);
      } else if (targetGoalId) {
        const errText = String(err);
        setChatErrorByGoal((prev) => ({ ...prev, [targetGoalId!]: errText }));
        if (errText.includes("is no longer available on")) {
          void refreshExternalProviders();
          window.setTimeout(() => void refreshExternalProviders(), 1500);
        }
        void recordErrorLog({
          level: "error",
          source: "chat",
          message: errText,
          details: `goal_id=${targetGoalId}`,
        });
      } else {
        setBannerError(String(err));
      }
    } finally {
      if (targetGoalId) {
        const finishedGoalId = targetGoalId;
        if (
          turnSettled &&
          inFlightDispatchByGoalRef.current.get(finishedGoalId) === turnSettled
        ) {
          inFlightDispatchByGoalRef.current.delete(finishedGoalId);
        }
        resolveTurn();

        const isCurrentTurn =
          turnSeq !== null &&
          dispatchSeqByGoalRef.current.get(finishedGoalId) === turnSeq;
        if (isCurrentTurn) {
          locallyInitiatedGoalsRef.current.delete(finishedGoalId);
          clearGoalGeneratingState(finishedGoalId);

          const wasAborted = abortedGoalIdsRef.current.delete(finishedGoalId);
          if (!wasAborted && !pendingDeleteGoalIdsRef.current.has(finishedGoalId)) {
            const nextQueued = popNextQueuedPrompt(finishedGoalId);
            if (nextQueued) {
              void dispatchChatPrompt(finishedGoalId, nextQueued.text, {
                composeMode: nextQueued.composeMode,
                targetNodeId: nextQueued.targetNodeId,
                thinkingLevel: nextQueued.thinkingLevel,
              });
            }
          }
        }
      }
    }
  }

  async function handleAnswerGoalQuestions(
    goalId: string,
    answers: GoalQuestionAnswerInput[],
  ) {
    if (answers.length === 0) return;
    setAnsweringQuestionsGoalIds((prev) => ({ ...prev, [goalId]: true }));
    try {
      const existing = questionsByGoal[goalId] ?? [];
      const updated = await answerGoalQuestions(goalId, answers);
      setQuestionsByGoal((prev) => ({ ...prev, [goalId]: updated }));
      const stillPending = updated.some((q) => q.status === "pending");
      setPendingQuestionGoalIds((prev) => {
        if (stillPending) return { ...prev, [goalId]: true };
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });

      const byId = new Map<string, GoalQuestion>();
      for (const q of [...existing, ...updated]) {
        byId.set(q.id, q);
      }
      const isSingle = answers.length === 1;
      const lines = answers.map((ans, idx) => {
        const q = byId.get(ans.question_id);
        const promptTitle = (q?.question ?? `Question ${idx + 1}`)
          .replace(/\r?\n+/g, " ")
          .trim();
        const parts: string[] = [];
        if (ans.selected_options.length > 0) {
          parts.push(ans.selected_options.join(", "));
        }
        if (ans.custom_answer && ans.custom_answer.trim().length > 0) {
          parts.push(ans.custom_answer.trim());
        }
        const answerText = parts.join(" — ") || "(no reply)";
        if (isSingle) {
          return `**${promptTitle}**  \n${answerText}`;
        }
        const indentedAnswer = answerText.replace(/\r?\n/g, "  \n   ");
        return `${idx + 1}. **${promptTitle}**  \n   ${indentedAnswer}`;
      });
      const formattedReply = lines.join("\n\n");
      await dispatchChatPrompt(goalId, formattedReply);
    } catch (err) {
      setChatErrorByGoal((prev) => ({ ...prev, [goalId]: String(err) }));
    } finally {
      setAnsweringQuestionsGoalIds((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
    }
  }

  async function handleDismissGoalQuestions(goalId: string) {
    setAnsweringQuestionsGoalIds((prev) => ({ ...prev, [goalId]: true }));
    try {
      await dismissGoalQuestions(goalId);
      setQuestionsByGoal((prev) => ({
        ...prev,
        [goalId]: (prev[goalId] ?? []).map((q) =>
          q.status === "pending" ? { ...q, status: "dismissed" } : q,
        ),
      }));
      setPendingQuestionGoalIds((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
    } catch (err) {
      setChatErrorByGoal((prev) => ({ ...prev, [goalId]: String(err) }));
    } finally {
      setAnsweringQuestionsGoalIds((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
    }
  }

  async function handleResolvePermissionApproval(
    goalId: string,
    approval: PermissionApproval,
    status: PermissionApprovalStatus,
  ) {
    setResolvingApprovalGoalIds((prev) => ({ ...prev, [goalId]: true }));
    try {
      const updated = await resolvePermissionApproval(approval.id, status);
      const nextList = (approvalsByGoal[goalId] ?? []).map((a) =>
        a.id === updated.id ? updated : a,
      );
      setApprovalsByGoal((prev) => ({ ...prev, [goalId]: nextList }));
      const stillPending = nextList.some((a) => a.status === "pending");
      setPendingApprovalGoalIds((prev) => {
        if (stillPending) return { ...prev, [goalId]: true };
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
    } catch (err) {
      setChatErrorByGoal((prev) => ({ ...prev, [goalId]: String(err) }));
    } finally {
      setResolvingApprovalGoalIds((prev) => {
        if (!(goalId in prev)) return prev;
        const next = { ...prev };
        delete next[goalId];
        return next;
      });
    }
  }

  async function handleSendPrompt() {
    const text = promptInput.trim();
    if (!text && pendingAttachments.length === 0) return;
    if (
      activeGoalId &&
      generatingGoalIdsRef.current[activeGoalId] &&
      pendingAttachments.length === 0
    ) {
      enqueuePromptForGoal(activeGoalId, text);
      setPromptInput("");
      return;
    }
    const attachmentsToSend = pendingAttachments;
    await dispatchChatPrompt(activeGoalId, text, {
      attachments: attachmentsToSend,
      clearInput: true,
    });
  }

  async function handleRunNextQueuedPrompt(goalId: string) {
    if (generatingGoalIdsRef.current[goalId]) return;
    const nextQueued = popNextQueuedPrompt(goalId);
    if (!nextQueued) return;
    await dispatchChatPrompt(goalId, nextQueued.text, {
      composeMode: nextQueued.composeMode,
      targetNodeId: nextQueued.targetNodeId,
      thinkingLevel: nextQueued.thinkingLevel,
    });
  }

  async function handleSendQueuedPromptNow(goalId: string, itemId: string) {
    const item = takeQueuedPromptById(goalId, itemId);
    if (!item) return;

    const isCurrentlyActive =
      Boolean(generatingGoalIdsRef.current[goalId]) ||
      inFlightDispatchByGoalRef.current.has(goalId);

    if (isCurrentlyActive) {
      const interruptSeq = (dispatchSeqByGoalRef.current.get(goalId) ?? 0) + 1;
      dispatchSeqByGoalRef.current.set(goalId, interruptSeq);
      abortedGoalIdsRef.current.add(goalId);
      const prevTurn = inFlightDispatchByGoalRef.current.get(goalId);
      locallyInitiatedGoalsRef.current.delete(goalId);
      clearGoalGeneratingState(goalId);
      await abortChatGeneration(goalId).catch(() => false);
      if (prevTurn) {
        await Promise.race([
          prevTurn,
          new Promise<void>((resolve) => window.setTimeout(resolve, 2000)),
        ]);
      }
      if (pendingDeleteGoalIdsRef.current.has(goalId)) return;
      if (dispatchSeqByGoalRef.current.get(goalId) !== interruptSeq) {
        prependQueuedPromptForGoal(goalId, item);
        return;
      }
      if (isTauriRuntime()) {
        await refreshGoalHistory(goalId);
      }
      if (pendingDeleteGoalIdsRef.current.has(goalId)) return;
      if (dispatchSeqByGoalRef.current.get(goalId) !== interruptSeq) {
        prependQueuedPromptForGoal(goalId, item);
        return;
      }
    }

    await dispatchChatPrompt(goalId, item.text, {
      composeMode: item.composeMode,
      targetNodeId: item.targetNodeId,
      thinkingLevel: item.thinkingLevel,
    });
  }

  async function handleStopGeneration() {
    if (!activeGoalId) return;
    const targetGoalId = activeGoalId;
    const stopSeq = (dispatchSeqByGoalRef.current.get(targetGoalId) ?? 0) + 1;
    dispatchSeqByGoalRef.current.set(targetGoalId, stopSeq);
    abortedGoalIdsRef.current.add(targetGoalId);
    locallyInitiatedGoalsRef.current.delete(targetGoalId);
    clearGoalGeneratingState(targetGoalId);
    await abortChatGeneration(targetGoalId).catch(() => false);
    void refreshGoalHistory(targetGoalId);
    void hydrateActiveChatStreams();
  }

  const sup = inventory.supervisor;
  const activeTps = lastTurnTps ?? sup.last_tok_per_sec;
  const sharingMode = resolveSharingMode(fleet.local_node.idle_policy);
  const sharingGuardrails = evaluateSharingGuardrails(
    fleet.local_node.idle_policy,
    fleet.local_node.idle_status,
    status,
    isAndroidHost,
  );
  const isSharingOnHolding =
    sharingMode === "on" && sharingGuardrails.holdingChecks.length > 0;
  const holdingGuardrailSummary = isSharingOnHolding
    ? sharingGuardrails.holdingChecks.map((c) => c.label).join(", ")
    : null;
  const isServingRemoteCompute =
    status.lifecycle_state === "COMPUTING" ||
    status.idle.state === "COMPUTING" ||
    status.idle.active_lease_id != null;
  const isComputingLocally =
    isAnyGenerating &&
    (targetNodeId === "local" ||
      (targetNodeId === "auto" &&
        (!electedConductor || electedConductor.is_local)));
  const isDeviceComputing = isServingRemoteCompute || isComputingLocally;
  const sharingBadge = isServingRemoteCompute
    ? "BUSY"
    : sharingMode === "on"
      ? "ON"
      : sharingMode === "idle"
        ? "IDLE"
        : "OFF";
  const projectSessionsMap = useMemo(() => {
    const map = new Map<string, ChatSession[]>();
    for (const p of projects) {
      map.set(p.id, []);
    }
    for (const sess of sessions) {
      if (sess.workspace_id && map.has(sess.workspace_id)) {
        map.get(sess.workspace_id)!.push(sess);
      }
    }
    return map;
  }, [projects, sessions]);

  const unassignedSessions = useMemo(() => {
    const projectIds = new Set(projects.map((p) => p.id));
    return sessions.filter(
      (s) => !s.workspace_id || !projectIds.has(s.workspace_id),
    );
  }, [projects, sessions]);

  const activeProject = useMemo(() => {
    if (activeSession) {
      return activeSession.workspace_id
        ? (projects.find((p) => p.id === activeSession.workspace_id) ?? null)
        : null;
    }
    return activeProjectId
      ? (projects.find((p) => p.id === activeProjectId) ?? null)
      : null;
  }, [projects, activeSession, activeProjectId]);

  const isOrchestrate = section === "orchestrate";
  const hasMobileNavActivity =
    isServingRemoteCompute ||
    hasActiveDownloads ||
    automationsSummary.running > 0;
  const enabledExternalProvidersCount = externalProviders.filter(
    (p) => p.enabled,
  ).length;
  const modelsNavBadge = hasActiveDownloads
    ? "DL"
    : inventory.installed.length > 0 && enabledExternalProvidersCount > 0
      ? `${inventory.installed.length}+${enabledExternalProvidersCount}`
      : inventory.installed.length > 0
        ? String(inventory.installed.length)
        : enabledExternalProvidersCount > 0
          ? String(enabledExternalProvidersCount)
          : undefined;
  const meshNavBadge = isServingRemoteCompute
    ? "BUSY"
    : fleet.paired_peers.length > 0
      ? `${status.online_peers_count + 1}/${fleet.paired_peers.length + 1}`
      : sharingBadge;

  const mobileSectionSubtitle = electedConductor
    ? `Conductor: ${electedConductor.display_name}`
    : `${status.online_peers_count} LAN peer(s) · mTLS 1.3`;

  const handleResetWorkspaceLayout = useCallback(() => {
    resetWorkspaceLayoutStorage();
    setSidebarCollapsed(false);
    setSidebarWidth(SIDEBAR_DEFAULT_WIDTH);
    setOrchestrateRailOpen(true);
  }, []);

  const navigateFromMobileDrawer = (next: NavSection) => {
    setSection(next);
    setMobileNavOpen(false);
  };

  const quickSharingOptions = useMemo(
    () => [
      {
        value: "on" as const,
        label: "On",
        icon: (
          <StatusDot
            tone={isSharingOnHolding ? "amber" : "emerald"}
            size="sm"
          />
        ),
        title: holdingGuardrailSummary
          ? `Sharing on, holding on ${holdingGuardrailSummary}`
          : "Always share compute with mesh",
      },
      {
        value: "idle" as const,
        label: "Idle",
        icon: <StatusDot tone="violet" size="sm" />,
        title: isAndroidHost
          ? "Share when screen is off and idle"
          : "Share when idle",
      },
      {
        value: "off" as const,
        label: "Off",
        icon: <StatusDot tone="neutral" size="sm" />,
        title: "Pause compute sharing",
      },
    ],
    [isAndroidHost, isSharingOnHolding, holdingGuardrailSummary],
  );

  const handleQuickSharingMode = useCallback(
    (next: SharingMode) => {
      if (next === "on") {
        void handlePatchIdlePolicy({
          share_enabled: true,
          share_while_active: true,
          screen_guard: false,
          paused_until_epoch_secs: null,
        });
      } else if (next === "idle") {
        void handlePatchIdlePolicy({
          share_enabled: true,
          share_while_active: false,
          screen_guard: true,
          paused_until_epoch_secs: null,
        });
      } else {
        void handlePatchIdlePolicy({
          share_enabled: false,
          paused_until_epoch_secs: null,
        });
      }
    },
    [handlePatchIdlePolicy],
  );

  const handleCycleSharingMode = useCallback(() => {
    const order: SharingMode[] = ["on", "idle", "off"];
    const next = order[(order.indexOf(sharingMode) + 1) % order.length];
    handleQuickSharingMode(next);
  }, [sharingMode, handleQuickSharingMode]);

  const sharingModeSummary =
    sharingMode === "on"
      ? isSharingOnHolding
        ? "Holding"
        : "Always on"
      : sharingMode === "idle"
        ? isAndroidHost
          ? "Screen off"
          : "When idle"
        : "Paused";

  return (
    <div
      className={`h-[100dvh] ime-bottom safe-x overflow-hidden flex flex-col md:flex-row bg-zinc-950 text-zinc-100 ${
        isResizingSidebar ? "select-none cursor-col-resize" : ""
      }`}
    >
      {/* Desktop Sidebar (manually resizable all the way to collapsed icon rail) */}
      <aside
        style={{
          width: `${sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth}px`,
        }}
        className={`hidden md:flex bg-zinc-900/50 flex-col justify-between shrink-0 overflow-y-auto overflow-x-hidden ${
          isResizingSidebar ? "" : "transition-[width] duration-200"
        } ${sidebarCollapsed ? "p-2" : "p-4"}`}
      >
        <div>
          {sidebarCollapsed ? (
            <div className="flex justify-center py-1 mb-4">
              <button
                type="button"
                onClick={() => setSidebarCollapsed(false)}
                className="p-2 rounded-full text-violet-400 hover:text-violet-300 hover:bg-zinc-800/60 transition"
                title="Expand sidebar"
                aria-label="Expand sidebar"
              >
                <SymphonyMark className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>
          ) : (
            <div className="flex items-center justify-between gap-2 pl-3 pr-1 py-1 mb-4">
              <div className="flex items-center gap-2.5 min-w-0">
                <SymphonyMark className="h-4 w-4 text-violet-400 shrink-0" aria-hidden="true" />
                <h1 className="font-semibold tracking-tight text-sm text-zinc-100 truncate">
                  Symphony
                </h1>
              </div>
              <button
                type="button"
                onClick={() => setSidebarCollapsed(true)}
                className="p-1.5 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/60 transition shrink-0"
                title="Collapse sidebar"
                aria-label="Collapse sidebar"
              >
                <ChevronFirst className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>
          )}

          <nav
            className={`grid grid-cols-2 md:grid-cols-1 ${
              sidebarCollapsed ? "gap-2" : "gap-1.5"
            }`}
          >
            <NavButton
              active={section === "orchestrate"}
              onClick={() => setSection("orchestrate")}
              icon={<TerminalSquare className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Orchestrate"
              collapsed={sidebarCollapsed}
            />
            <NavButton
              active={section === "automate"}
              onClick={() => setSection("automate")}
              icon={<Clock className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Automate"
              collapsed={sidebarCollapsed}
              badgePulse={automationsSummary.running > 0}
              badge={
                automationsSummary.running > 0
                  ? `${automationsSummary.running} RUN`
                  : automationsSummary.active > 0
                    ? String(automationsSummary.active)
                    : undefined
              }
            />
            <NavButton
              active={section === "skills"}
              onClick={() => setSection("skills")}
              icon={<Sparkles className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Intelligence"
              collapsed={sidebarCollapsed}
              badge={
                skillsCount != null && skillsCount > 0
                  ? String(skillsCount)
                  : undefined
              }
            />
            <NavButton
              active={section === "models"}
              onClick={() => {
                setModelsInitialFocus("local");
                setSection("models");
              }}
              icon={<HardDriveDownload className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Models"
              collapsed={sidebarCollapsed}
              badgePulse={hasActiveDownloads}
              badge={modelsNavBadge}
            />
            <NavButton
              active={section === "mesh"}
              onClick={() => setSection("mesh")}
              icon={<Cpu className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Mesh"
              collapsed={sidebarCollapsed}
              badgePulse={isServingRemoteCompute}
              badge={meshNavBadge}
            />
            <NavButton
              active={section === "permissions"}
              onClick={() => setSection("permissions")}
              icon={<ShieldCheck className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Permissions"
              collapsed={sidebarCollapsed}
              badge={
                permissionRulesCount != null && permissionRulesCount > 0
                  ? String(permissionRulesCount)
                  : undefined
              }
            />
            <NavButton
              active={section === "settings"}
              onClick={() => setSection("settings")}
              icon={<Settings className="h-4 w-4 shrink-0" aria-hidden="true" />}
              label="Settings"
              collapsed={sidebarCollapsed}
            />
          </nav>
        </div>

        {/* Engine, Mesh & Runtime Status Indicator */}
        {sidebarCollapsed ? (
          <div className="hidden md:flex flex-col items-center gap-2 mt-6">
            <button
              type="button"
              onClick={handleCycleSharingMode}
              className="h-10 w-10 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-zinc-700 flex flex-col items-center justify-center gap-0.5 transition"
              title={
                holdingGuardrailSummary
                  ? `Share Compute: ON (Holding on ${holdingGuardrailSummary}) · Click to cycle`
                  : `Share Compute: ${sharingMode.toUpperCase()} (${sharingModeSummary}) · Click to cycle`
              }
              aria-label={
                holdingGuardrailSummary
                  ? `Share Compute: on, holding on ${holdingGuardrailSummary}. Click to cycle sharing mode`
                  : `Share Compute: ${sharingMode}. Click to cycle sharing mode`
              }
            >
              <StatusDot
                tone={
                  sharingMode === "on"
                    ? isSharingOnHolding
                      ? "amber"
                      : "emerald"
                    : sharingMode === "idle"
                      ? "violet"
                      : "neutral"
                }
                size="sm"
              />
              <span className="text-[0.5625rem] font-mono leading-none uppercase text-zinc-300">
                {sharingMode}
              </span>
            </button>
            <button
              type="button"
              onClick={() => setSidebarCollapsed(false)}
              className={`h-10 w-10 rounded-full border flex items-center justify-center transition ${
                isServingRemoteCompute
                  ? "border-violet-500/45 bg-violet-500/15 hover:bg-violet-500/25"
                  : isComputingLocally
                    ? "border-emerald-500/40 bg-emerald-500/10 hover:bg-emerald-500/20"
                    : "border-zinc-800 bg-zinc-900/80 hover:border-zinc-700"
              }`}
              title={[
                `Compute: ${
                  isServingRemoteCompute
                    ? "Serving peer"
                    : isComputingLocally
                      ? "Active local"
                      : status.lifecycle_state === "IDLE_ELIGIBLE" ||
                          status.lifecycle_state === "MODEL_WARM"
                        ? "Ready to share"
                        : "Idle"
                }`,
                `Engine: Active · :${status.daemon_port}`,
                `mTLS Mesh: :${status.mesh_port} · ${status.online_peers_count} online`,
                `Local LLM: ${
                  sup.state === "ready"
                    ? sup.loaded_model_name || sup.loaded_model_id || "Ready"
                    : sup.state.toUpperCase()
                }`,
                ...(activeTps != null
                  ? [`Throughput: ${activeTps.toFixed(1)} tok/s`]
                  : []),
                "Click to expand sidebar",
              ].join("\n")}
              aria-label="Expand sidebar to view runtime status"
            >
              <StatusDot
                tone={isServingRemoteCompute ? "violet" : "emerald"}
                pulse={isServingRemoteCompute || isComputingLocally}
              />
            </button>
          </div>
        ) : sidebarWidth < SIDEBAR_COMPACT_STATUS_THRESHOLD ? (
          <div className="hidden md:block mt-6 space-y-2.5">
            <div className="space-y-1">
              <div className="flex items-center justify-between gap-1.5 px-0.5 text-[0.6875rem]">
                <span className="text-zinc-400 font-medium truncate">Share</span>
                <span
                  className={`font-mono truncate ${
                    isSharingOnHolding ? "text-amber-300" : "text-zinc-400"
                  }`}
                  title={
                    holdingGuardrailSummary
                      ? `Holding on ${holdingGuardrailSummary}`
                      : undefined
                  }
                >
                  {sharingModeSummary}
                </span>
              </div>
              <SegmentedControl
                options={quickSharingOptions}
                value={sharingMode}
                onChange={handleQuickSharingMode}
                size="sm"
                fullWidth
                ariaLabel="Compute sharing mode"
              />
            </div>
            <div
              className={`rounded-xl border p-2.5 text-xs space-y-1.5 transition-colors ${
                isServingRemoteCompute
                  ? "border-violet-500/45 bg-violet-500/10"
                  : isComputingLocally
                    ? "border-emerald-500/40 bg-emerald-500/10"
                    : "border-zinc-800 bg-zinc-900/80"
              }`}
              title={[
                `Compute: ${
                  isServingRemoteCompute
                    ? "Serving peer"
                    : isComputingLocally
                      ? "Active local"
                      : status.lifecycle_state === "IDLE_ELIGIBLE" ||
                          status.lifecycle_state === "MODEL_WARM"
                        ? "Ready to share"
                        : "Idle"
                }`,
                `Engine: Active · :${status.daemon_port}`,
                `mTLS Mesh: :${status.mesh_port} · ${status.online_peers_count} online`,
                `Local LLM: ${
                  sup.state === "ready"
                    ? sup.loaded_model_name || sup.loaded_model_id || "Ready"
                    : sup.state.toUpperCase()
                }`,
                `Keystore: ${
                  status.secret_backend === "android_keystore"
                    ? "Android Keystore"
                    : status.secret_backend === "os_keychain"
                      ? "OS Keychain"
                      : "0600 Vault"
                }`,
                ...(activeTps != null
                  ? [`Throughput: ${activeTps.toFixed(1)} tok/s`]
                  : []),
              ].join("\n")}
            >
              <div className="flex items-center justify-between gap-1.5 min-w-0 min-h-5">
                {isServingRemoteCompute ? (
                  <>
                    <span className="inline-flex items-center gap-1.5 min-w-0 font-medium text-violet-200 whitespace-nowrap truncate">
                      <StatusDot tone="violet" pulse />
                      <span className="truncate">Serving peer</span>
                    </span>
                    <button
                      type="button"
                      onClick={() => void handleTriggerFastYield()}
                      className="px-1.5 py-0.5 rounded-full border border-rose-500/40 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-[0.625rem] font-medium shrink-0 transition"
                      title="Stop serving remote compute on this device"
                    >
                      Stop
                    </button>
                  </>
                ) : isComputingLocally ? (
                  <span className="inline-flex items-center gap-1.5 min-w-0 font-medium text-emerald-200 whitespace-nowrap truncate">
                    <StatusDot tone="emerald" pulse />
                    <span className="truncate">Active local</span>
                  </span>
                ) : status.lifecycle_state === "IDLE_ELIGIBLE" ||
                  status.lifecycle_state === "MODEL_WARM" ? (
                  <span className="inline-flex items-center gap-1.5 min-w-0 font-medium text-emerald-300 whitespace-nowrap truncate">
                    <StatusDot tone="emerald" />
                    <span className="truncate">Ready to share</span>
                  </span>
                ) : (
                  <span className="inline-flex items-center gap-1.5 min-w-0 font-medium text-zinc-400 whitespace-nowrap truncate">
                    <StatusDot tone="neutral" />
                    <span className="truncate">Idle</span>
                  </span>
                )}
              </div>

              <div className="font-mono text-[0.6875rem] text-zinc-400 truncate">
                :{status.daemon_port} · {status.online_peers_count}{" "}
                {status.online_peers_count === 1 ? "peer" : "peers"}
              </div>

              <div className="flex items-center justify-between gap-1.5 min-w-0 text-[0.6875rem]">
                <span
                  className={`truncate font-medium ${
                    sup.state === "ready"
                      ? "text-violet-200"
                      : sup.state === "starting"
                        ? "text-amber-200"
                        : sup.state === "error"
                          ? "text-rose-200"
                          : "text-zinc-500"
                  }`}
                >
                  {sup.state === "ready"
                    ? sup.loaded_model_name || sup.loaded_model_id || "Ready"
                    : sup.state.toUpperCase()}
                </span>
                {activeTps != null && (
                  <span className="font-mono text-emerald-300 whitespace-nowrap shrink-0">
                    {activeTps.toFixed(1)} t/s
                  </span>
                )}
              </div>
            </div>
          </div>
        ) : (
          <div className="hidden md:block mt-6 space-y-2.5">
            <div className="space-y-1.5">
              <div className="flex items-center justify-between gap-2 px-0.5 text-[0.6875rem]">
                <span className="text-zinc-400 font-medium">Share Compute</span>
                <span
                  className={`font-mono truncate ${
                    isSharingOnHolding ? "text-amber-300" : "text-zinc-400"
                  }`}
                  title={
                    holdingGuardrailSummary
                      ? `Holding on ${holdingGuardrailSummary}`
                      : undefined
                  }
                >
                  {sharingModeSummary}
                </span>
              </div>
              <SegmentedControl
                options={quickSharingOptions}
                value={sharingMode}
                onChange={handleQuickSharingMode}
                size="sm"
                fullWidth
                ariaLabel="Compute sharing mode"
              />
            </div>

            <div
              className={`rounded-xl border overflow-hidden text-xs transition-colors ${
                isServingRemoteCompute
                  ? "border-violet-500/45 bg-violet-500/10"
                  : isComputingLocally
                    ? "border-emerald-500/40 bg-emerald-500/10"
                    : "border-zinc-800 bg-zinc-900/80"
              }`}
            >
              <div className="flex items-stretch border-b border-zinc-800/80">
                <div className="flex-1 min-w-0 flex items-center justify-between gap-2 px-3.5 py-2.5 min-h-11">
                  <span className="text-zinc-400 whitespace-nowrap shrink-0">Compute</span>
                  {isServingRemoteCompute ? (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-violet-500/20 border border-violet-400/35 text-violet-200 font-medium whitespace-nowrap">
                      <StatusDot tone="violet" pulse />
                      Serving peer
                    </span>
                  ) : isComputingLocally ? (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-emerald-500/20 border border-emerald-400/35 text-emerald-200 font-medium whitespace-nowrap">
                      <StatusDot tone="emerald" pulse />
                      Active local
                    </span>
                  ) : status.lifecycle_state === "IDLE_ELIGIBLE" ||
                    status.lifecycle_state === "MODEL_WARM" ? (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-transparent bg-zinc-800/90 text-emerald-300 font-medium whitespace-nowrap">
                      <StatusDot tone="emerald" />
                      Ready to share
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-transparent bg-zinc-800/60 text-zinc-400 font-medium whitespace-nowrap">
                      <StatusDot tone="neutral" />
                      Idle
                    </span>
                  )}
                </div>
                {isServingRemoteCompute && (
                  <button
                    type="button"
                    onClick={() => void handleTriggerFastYield()}
                    aria-label="Stop serving remote compute"
                    title="Stop serving remote compute on this device"
                    className="aspect-square min-h-11 shrink-0 border-l border-rose-500/35 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 flex items-center justify-center transition"
                  >
                    <Square className="h-3.5 w-3.5 fill-current" aria-hidden="true" />
                  </button>
                )}
              </div>

              <div className="p-3.5 space-y-2.5">

              <div className="flex items-center justify-between gap-2 min-h-6">
                <span className="text-zinc-400 whitespace-nowrap shrink-0">Engine</span>
                <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-transparent bg-emerald-500/15 text-emerald-300 font-medium whitespace-nowrap">
                  <StatusDot tone="emerald" />
                  Active · :{status.daemon_port}
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 min-h-5">
                <span className="text-zinc-400 whitespace-nowrap shrink-0">mTLS Mesh</span>
                <span className="font-mono text-violet-200 truncate">
                  :{status.mesh_port} · {status.online_peers_count} online
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 min-h-6">
                <span className="text-zinc-400 whitespace-nowrap shrink-0">Local LLM</span>
                <span
                  className={`px-2 py-0.5 rounded-full border border-transparent font-medium truncate max-w-[140px] ${
                    sup.state === "ready"
                      ? "bg-violet-500/20 text-violet-200"
                      : sup.state === "starting"
                        ? "bg-amber-500/20 text-amber-200"
                        : sup.state === "error"
                          ? "bg-rose-500/20 text-rose-200"
                          : "bg-zinc-800 text-zinc-400"
                  }`}
                >
                  {sup.state === "ready"
                    ? sup.loaded_model_name || sup.loaded_model_id || "Ready"
                    : sup.state.toUpperCase()}
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 min-h-5">
                <span className="text-zinc-400 whitespace-nowrap shrink-0">Keystore</span>
                <span className="font-mono text-zinc-300 truncate">
                  {status.secret_backend === "android_keystore"
                    ? "Android Keystore"
                    : status.secret_backend === "os_keychain"
                      ? "OS Keychain"
                      : "0600 Vault"}
                </span>
              </div>

              {activeTps != null && (
                <div className="flex items-center justify-between gap-2 pt-1 border-t border-zinc-800/80">
                  <span className="text-zinc-400 whitespace-nowrap shrink-0">Throughput</span>
                  <span className="font-mono text-emerald-300 whitespace-nowrap">
                    {activeTps.toFixed(1)} tok/s
                  </span>
                </div>
              )}
              </div>
            </div>
          </div>
        )}
      </aside>
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize navigation sidebar"
        aria-valuemin={SIDEBAR_COLLAPSED_WIDTH}
        aria-valuemax={SIDEBAR_MAX_WIDTH}
        aria-valuenow={sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth}
        tabIndex={0}
        title="Drag to resize · Drag left to collapse · Double-click to reset"
        onPointerDown={handleSidebarResizePointerDown}
        onPointerMove={handleSidebarResizePointerMove}
        onPointerUp={finishSidebarResize}
        onPointerCancel={finishSidebarResize}
        onDoubleClick={handleSidebarResizeDoubleClick}
        onKeyDown={handleSidebarResizeKeyDown}
        className="hidden md:flex relative w-px shrink-0 bg-zinc-800/80 cursor-col-resize group focus:outline-none z-10"
      >
        <span
          aria-hidden="true"
          className="absolute inset-y-0 -left-1 -right-1"
        />
        <span
          aria-hidden="true"
          className={`pointer-events-none absolute inset-y-0 left-1/2 -translate-x-1/2 transition-all duration-150 ${
            isResizingSidebar
              ? "w-0.5 bg-violet-500"
              : "w-px bg-transparent group-hover:w-0.5 group-hover:bg-violet-500/70 group-focus-visible:w-0.5 group-focus-visible:bg-violet-500"
          }`}
        />
      </div>

      {/* Main Content (all 7 top-level views use the full-bleed Quiet Studio frame) */}
      <main
        className={`${
          mobileNavOpen ? "hidden md:flex" : "flex"
        } flex-1 flex-col min-w-0 min-h-0 overflow-hidden`}
      >
        {isOrchestrate ? (
          <>
            {activeChatError && (
              <Banner
                variant="error"
                message={activeChatError}
                onDismiss={() => {
                  if (activeGoalId) {
                    setChatErrorByGoal((prev) => {
                      if (!(activeGoalId in prev)) return prev;
                      const next = { ...prev };
                      delete next[activeGoalId];
                      return next;
                    });
                  }
                }}
                className="mx-3 sm:mx-4 mt-3 shrink-0"
              />
            )}

            {/* 1. ORCHESTRATE VIEW (Calm Studio · Quiet Composer-First) */}
            <OrchestrateView
            status={status}
            fleet={fleet}
            inventory={inventory}
            externalProviders={externalProviders}
            sup={sup}
            electedConductor={electedConductor}
            onlineInferencePeers={onlineInferencePeers}
            canServeRemotely={canServeRemotely}
            canCreateProjects={canCreateProjects}
            isTauri={isTauriRuntime()}
            isServingRemoteCompute={isServingRemoteCompute}
            isDeviceComputing={isDeviceComputing}
            hasMobileNavActivity={hasMobileNavActivity}
            activeTps={activeChatTps}
            lastRoutedLabel={lastRoutedLabel}
            projects={projects}
            expandedProjectIds={expandedProjectIds}
            activeProjectId={activeProjectId}
            activeProject={activeProject}
            projectSessionsMap={projectSessionsMap}
            unassignedSessions={unassignedSessions}
            sessions={sessions}
            activeGoalId={activeGoalId}
            activeSession={activeSession}
            messages={messages}
            toolInvocations={toolInvocations}
            liveStreamBlocks={liveStreamBlocks}
            nodeDisplayLookup={nodeDisplayLookup}
            projectAddMode={projectAddMode}
            manualFolderPath={manualFolderPath}
            isProjectBusy={isProjectBusy}
            isMeshBusy={isMeshBusy}
            mobileProjectsOpen={mobileProjectsOpen}
            orchestrateRailOpen={orchestrateRailOpen}
            composeMode={composeMode}
            thinkingLevel={thinkingLevel}
            routePopoverOpen={routePopoverOpen}
            modelPopoverOpen={modelPopoverOpen}
            targetNodeId={targetNodeId}
            selectedModelId={selectedModelId}
            isModelBusy={isModelBusy}
            promptInput={promptInput}
            queuedPrompts={
              activeGoalId ? (queuedPromptsByGoal[activeGoalId] ?? []) : []
            }
            pendingQuestions={
              activeGoalId
                ? (questionsByGoal[activeGoalId] ?? []).filter(
                    (q) => q.status === "pending",
                  )
                : []
            }
            pendingQuestionGoalIds={{
              ...pendingQuestionGoalIds,
              ...pendingApprovalGoalIds,
            }}
            answeringQuestions={Boolean(
              activeGoalId && answeringQuestionsGoalIds[activeGoalId],
            )}
            pendingApprovals={
              activeGoalId
                ? (approvalsByGoal[activeGoalId] ?? []).filter(
                    (a) => a.status === "pending",
                  )
                : []
            }
            resolvingApproval={Boolean(
              activeGoalId && resolvingApprovalGoalIds[activeGoalId],
            )}
            subagents={activeGoalId ? (subagentsByGoal[activeGoalId] ?? []) : []}
            onCancelSubagent={async (subagentId) => {
              await cancelSubagent(subagentId);
              if (activeGoalId) {
                setSubagentsByGoal((prev) => ({
                  ...prev,
                  [activeGoalId]: (prev[activeGoalId] ?? []).map((s) =>
                    s.id === subagentId ? { ...s, status: "cancelled" } : s,
                  ),
                }));
              }
            }}
            bundleSyncNonce={
              activeGoalId ? (bundleSyncNonceByGoal[activeGoalId] ?? 0) : 0
            }
            isGenerating={isGenerating}
            generatingGoalIds={generatingGoalIds}
            unreadGoalIds={unreadGoalIds}
            chatErrorByGoal={chatErrorByGoal}
            composerControlsRef={composerControlsRef}
            promptTextareaRef={promptTextareaRef}
            onSetSection={(next) => {
              if (next === "providers") {
                setModelsInitialFocus("external");
                setSection("models");
              } else {
                if (next === "models") setModelsInitialFocus("local");
                setSection(next);
              }
            }}
            onSetProjectAddMode={setProjectAddMode}
            onSetManualFolderPath={setManualFolderPath}
            onSetMobileProjectsOpen={setMobileProjectsOpen}
            onOpenMobileNav={() => setMobileNavOpen(true)}
            onToggleRail={() => setOrchestrateRailOpen((v) => !v)}
            onSetComposeMode={setComposeMode}
            onSetThinkingLevel={setThinkingLevel}
            onSetRoutePopoverOpen={setRoutePopoverOpen}
            onSetModelPopoverOpen={setModelPopoverOpen}
            onSetTargetNodeId={setTargetNodeId}
            onSetSelectedModelId={setSelectedModelId}
            onSetPromptInput={setPromptInput}
            pendingAttachments={pendingAttachments}
            onAddAttachments={(items) => {
              const key = activeGoalRef.current ?? NEW_CHAT_STATE_KEY;
              setPendingAttachmentsByGoal((prev) => ({
                ...prev,
                [key]: [...(prev[key] ?? []), ...items].slice(0, 6),
              }));
            }}
            onRemoveAttachment={(localId) => {
              const key = activeGoalRef.current ?? NEW_CHAT_STATE_KEY;
              setPendingAttachmentsByGoal((prev) => {
                const existing = prev[key];
                if (!existing) return prev;
                const filtered = existing.filter((a) => a.localId !== localId);
                if (filtered.length === 0) {
                  const next = { ...prev };
                  delete next[key];
                  return next;
                }
                return { ...prev, [key]: filtered };
              });
            }}
            onSetActiveGoalId={handleSelectActiveGoal}
            onSetActiveProjectId={setActiveProjectId}
            onClearAllUnread={clearAllUnread}
            onToggleProjectExpanded={toggleProjectExpanded}
            onSelectProjectFolder={() => void handleSelectProjectFolder()}
            onAddManualFolder={handleAddManualFolder}
            onRemoveProject={(proj) => void handleRemoveProject(proj)}
            onCreateSession={(pid, opts) => void handleCreateSession(pid, opts)}
            onDeleteSession={(gid) => void handleDeleteSession(gid)}
            onSyncFleet={() => void handleSyncFleet()}
            onLoadModel={(mid) => void handleLoadModel(mid)}
            onSendPrompt={() => void handleSendPrompt()}
            onStopGeneration={() => void handleStopGeneration()}
            onRemoveQueuedPrompt={(itemId) => {
              if (activeGoalId) handleRemoveQueuedPrompt(activeGoalId, itemId);
            }}
            onEditQueuedPrompt={(itemId) => {
              if (activeGoalId) handleEditQueuedPrompt(activeGoalId, itemId);
            }}
            onClearQueuedPrompts={() => {
              if (activeGoalId) handleClearQueuedPrompts(activeGoalId);
            }}
            onRunNextQueuedPrompt={() => {
              if (activeGoalId) void handleRunNextQueuedPrompt(activeGoalId);
            }}
            onSendQueuedPromptNow={(itemId) => {
              if (activeGoalId) {
                void handleSendQueuedPromptNow(activeGoalId, itemId);
              }
            }}
            onAnswerQuestions={(answers) => {
              if (activeGoalId) {
                void handleAnswerGoalQuestions(activeGoalId, answers);
              }
            }}
            onDismissQuestions={() => {
              if (activeGoalId) {
                void handleDismissGoalQuestions(activeGoalId);
              }
            }}
            onResolveApproval={(approval, status) => {
              if (activeGoalId) {
                void handleResolvePermissionApproval(
                  activeGoalId,
                  approval,
                  status,
                );
              }
            }}
            onTriggerFastYield={() => void handleTriggerFastYield()}
          />
          </>
        ) : section === "automate" ? (
          <AutomateView
            daemonPort={status.daemon_port}
            workspaces={projects}
            installedModels={inventory.installed}
            pairedPeers={fleet.paired_peers}
            localNodeId={status.node_id}
            localDisplayName={status.display_name}
            isDeviceComputing={isDeviceComputing}
            isServingRemoteCompute={isServingRemoteCompute}
            hasMobileNavActivity={hasMobileNavActivity}
            onOpenMobileNav={() => setMobileNavOpen(true)}
            onSetSection={(next) => setSection(next)}
            onOpenRunInOrchestrate={(goalId, workspaceId) =>
              void handleOpenAutomationRunInOrchestrate(goalId, workspaceId)
            }
            onSummaryChange={setAutomationsSummary}
          />
        ) : section === "permissions" ? (
          <PermissionsView
            workspaces={projects}
            activeWorkspaceId={activeProjectId}
            localNodeId={status.node_id}
            isDeviceComputing={isDeviceComputing}
            isServingRemoteCompute={isServingRemoteCompute}
            hasMobileNavActivity={hasMobileNavActivity}
            onOpenMobileNav={() => setMobileNavOpen(true)}
            onSetSection={(next) => setSection(next)}
            onRuleCountChange={setPermissionRulesCount}
          />
        ) : section === "skills" ? (
          <SkillsView
            daemonPort={status.daemon_port}
            activeWorkspaceId={activeProjectId}
            isDeviceComputing={isDeviceComputing}
            isServingRemoteCompute={isServingRemoteCompute}
            hasMobileNavActivity={hasMobileNavActivity}
            onOpenMobileNav={() => setMobileNavOpen(true)}
            onSetSection={(next) => setSection(next)}
            onSkillsCountChange={setSkillsCount}
          />
        ) : section === "models" ? (
          <ModelsView
            inventory={inventory}
            sup={sup}
            isModelBusy={isModelBusy}
            customUrl={customUrl}
            customName={customName}
            customSha256={customSha256}
            localGgufPath={localGgufPath}
            copiedDeviceField={copiedDeviceField}
            onSetCustomUrl={setCustomUrl}
            onSetCustomName={setCustomName}
            onSetCustomSha256={setCustomSha256}
            onSetLocalGgufPath={setLocalGgufPath}
            onCopyDeviceField={handleCopyDeviceField}
            onLoadModel={(mid) => void handleLoadModel(mid)}
            onUnloadModel={() => void handleUnloadModel()}
            onUpdateInferenceSettings={(ctx, kv) =>
              void handleUpdateInferenceSettings(ctx, kv)
            }
            onSetModelContextOverride={(mid, ctx) =>
              void handleSetModelContextOverride(mid, ctx)
            }
            onUpdateEngineConfig={(engine) => handleUpdateEngineConfig(engine)}
            onSetModelInferenceOverride={(mid, ov) =>
              void handleSetModelInferenceOverride(mid, ov)
            }
            onOpenRuntimeSettings={() => {
              setSettingsInitialSection("runtime");
              setSection("settings");
            }}
            onDeleteModel={(mid) => void handleDeleteModel(mid)}
            onCatalogDownload={(mid) => void handleCatalogDownload(mid)}
            onCustomCatalogDownload={(eid) =>
              void handleCustomCatalogDownload(eid)
            }
            onDeleteCustomCatalogEntry={(eid) =>
              void handleDeleteCustomCatalogEntry(eid)
            }
            onCancelDownload={(mid) => void cancelModelDownload(mid)}
            onCustomDownload={handleCustomDownload}
            onImportLocal={handleImportLocal}
            onPickAndImportLocal={handlePickAndImportLocal}
            onOpenChat={() => setSection("orchestrate")}
            providers={externalProviders}
            policy={externalProviderPolicy}
            busyProviderId={busyProviderId}
            isTestingAll={isTestingAllProviders}
            onUpsertProvider={handleUpsertExternalProvider}
            onDeleteProvider={handleDeleteExternalProvider}
            onToggleProvider={handleToggleExternalProvider}
            onTestProvider={handleTestExternalProvider}
            onTestAllProviders={handleTestAllExternalProviders}
            onTestDraft={handleTestExternalProviderDraft}
            onUpdatePolicy={handleUpdateExternalProviderPolicy}
            initialFocus={modelsInitialFocus}
            isDeviceComputing={isDeviceComputing}
            isServingRemoteCompute={isServingRemoteCompute}
            hasMobileNavActivity={hasMobileNavActivity}
            onOpenMobileNav={() => setMobileNavOpen(true)}
            onSetSection={(next) => setSection(next)}
          />
        ) : section === "mesh" ? (
          <MeshView
            status={status}
            fleet={fleet}
            electedConductor={electedConductor}
            isAndroidHost={isAndroidHost}
            isServiceBusy={isServiceBusy}
            nodeDisplayLookup={nodeDisplayLookup}
            wizardTab={wizardTab}
            pairingPanelOpen={pairingPanelOpen}
            pairing={pairing}
            pairingNowMs={pairingNowMs}
            isMeshBusy={isMeshBusy}
            joinEndpoint={joinEndpoint}
            joinPin={joinPin}
            joinExpectedFp={joinExpectedFp}
            joinQrUri={joinQrUri}
            hostSyncScope={hostSyncScope}
            joinSyncScope={joinSyncScope}
            staticPeerInput={staticPeerInput}
            copiedDeviceField={copiedDeviceField}
            isDeviceComputing={isDeviceComputing}
            isServingRemoteCompute={isServingRemoteCompute}
            hasMobileNavActivity={hasMobileNavActivity}
            onOpenMobileNav={() => setMobileNavOpen(true)}
            onSetSection={(next) => setSection(next)}
            onSetWizardTab={setWizardTab}
            onSetPairingPanelOpen={setPairingPanelOpen}
            onSetJoinEndpoint={setJoinEndpoint}
            onSetJoinPin={setJoinPin}
            onSetJoinExpectedFp={setJoinExpectedFp}
            onSetJoinQrUri={setJoinQrUri}
            onSetHostSyncScope={setHostSyncScope}
            onSetJoinSyncScope={setJoinSyncScope}
            onSetStaticPeerInput={setStaticPeerInput}
            onCopyDeviceField={handleCopyDeviceField}
            onSyncFleet={() => void handleSyncFleet()}
            onGeneratePairing={(scope) => void handleGeneratePairing(scope)}
            onJoinByPin={handleJoinByPin}
            onJoinByQrUri={handleJoinByQrUri}
            onSetPeerSyncScope={(nid, name, scope) =>
              void handleSetPeerSyncScope(nid, name, scope)
            }
            onRemovePeer={(nid, name) => void handleRemovePeer(nid, name)}
            onAddStaticPeer={handleAddStaticPeer}
            onRemoveStaticPeer={(ep) => void handleRemoveStaticPeer(ep)}
            onRouteChatToPeer={(nid) => {
              setTargetNodeId(nid);
              setSection("orchestrate");
            }}
            onPatchIdlePolicy={handlePatchIdlePolicy}
            onTriggerFastYield={handleTriggerFastYield}
            onToggleAutostart={handleToggleAutostart}
            onSaveDisplayName={handleSaveDisplayName}
            onDetectDisplayName={handleDetectDisplayName}
            onToggleAndroidFgs={handleToggleAndroidFgs}
            onRequestDozeExemption={handleRequestDozeExemption}
          />
        ) : (
          <SettingsView
            themePreference={themePreference}
            resolvedTheme={resolvedTheme}
            onChangeTheme={setThemePreference}
            accentPreference={accentPreference}
            onChangeAccent={setAccentPreference}
            palettePreference={palettePreference}
            onChangePalette={setPalettePreference}
            textScalePreference={textScalePreference}
            onChangeTextScale={setTextScalePreference}
            reducedMotion={reducedMotion}
            onChangeReducedMotion={setReducedMotion}
            hexagonify={hexagonify}
            onChangeHexagonify={setHexagonify}
            onResetWorkspaceLayout={handleResetWorkspaceLayout}
            status={status}
            inventory={inventory}
            isEngineBusy={isModelBusy === "__engine__"}
            onUpdateEngineConfig={handleUpdateEngineConfig}
            initialSection={settingsInitialSection}
            onOpenModelsRuntime={() => {
              setModelsInitialFocus("local");
              setSection("models");
            }}
            errorLogCount={errorLogCount}
            onErrorLogCountChange={setErrorLogCount}
            hasMobileNavActivity={hasMobileNavActivity}
            onOpenMobileNav={() => setMobileNavOpen(true)}
          />
        )}
      </main>

      {/* Mobile Full-Screen Root Menu View (Cold-Start Landing on < md) */}
      {mobileNavOpen && (
        <section
          aria-label="Symphony menu"
          className="md:hidden flex-1 min-h-0 flex flex-col justify-between bg-zinc-950"
        >
          <div className="flex flex-col min-h-0 flex-1">
            {/* Brand Header */}
            <header className="safe-top pb-2.5 px-4 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur shrink-0">
              <div className="min-h-11 flex items-center justify-between gap-2">
                <div className="flex items-center gap-2.5 min-w-0">
                  <div className="h-9 w-9 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300 shrink-0">
                    <SymphonyMark className="h-[18px] w-[18px]" aria-hidden="true" />
                  </div>
                  <div className="min-w-0">
                    <div className="text-sm font-semibold text-zinc-100 leading-tight truncate">
                      Symphony
                    </div>
                    <div className="text-[0.6875rem] text-violet-300 leading-tight mt-0.5 truncate">
                      {mobileSectionSubtitle}
                    </div>
                  </div>
                </div>
                {isDeviceComputing && (
                  <button
                    type="button"
                    onClick={() =>
                      navigateFromMobileDrawer(
                        isServingRemoteCompute ? "mesh" : "orchestrate",
                      )
                    }
                    className={`touch-target inline-flex items-center gap-1.5 min-h-9 px-2.5 py-1.5 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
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
                )}
              </div>
            </header>

            {/* Scrollable Primary Navigation (Exact Desktop Order, Rail-Style Drill-In) */}
            <nav className="flex-1 overflow-y-auto no-scrollbar flex flex-col gap-1 px-3 py-2.5">
              <NavButton
                active={section === "orchestrate"}
                onClick={() => navigateFromMobileDrawer("orchestrate")}
                icon={<TerminalSquare className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Orchestrate"
                showChevron
              />
              <NavButton
                active={section === "automate"}
                onClick={() => navigateFromMobileDrawer("automate")}
                icon={<Clock className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Automate"
                badgePulse={automationsSummary.running > 0}
                badge={
                  automationsSummary.running > 0
                    ? `${automationsSummary.running} RUN`
                    : automationsSummary.active > 0
                      ? String(automationsSummary.active)
                      : undefined
                }
                showChevron
              />
              <NavButton
                active={section === "skills"}
                onClick={() => navigateFromMobileDrawer("skills")}
                icon={<Sparkles className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Intelligence"
                badge={
                  skillsCount != null && skillsCount > 0
                    ? String(skillsCount)
                    : undefined
                }
                showChevron
              />
              <NavButton
                active={section === "models"}
                onClick={() => {
                  setModelsInitialFocus("local");
                  navigateFromMobileDrawer("models");
                }}
                icon={<HardDriveDownload className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Models"
                badgePulse={hasActiveDownloads}
                badge={modelsNavBadge}
                showChevron
              />
              <NavButton
                active={section === "mesh"}
                onClick={() => navigateFromMobileDrawer("mesh")}
                icon={<Cpu className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Mesh"
                badgePulse={isServingRemoteCompute}
                badge={meshNavBadge}
                showChevron
              />
              <NavButton
                active={section === "permissions"}
                onClick={() => navigateFromMobileDrawer("permissions")}
                icon={<ShieldCheck className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Permissions"
                badge={
                  permissionRulesCount != null && permissionRulesCount > 0
                    ? String(permissionRulesCount)
                    : undefined
                }
                showChevron
              />
              <NavButton
                active={section === "settings"}
                onClick={() => navigateFromMobileDrawer("settings")}
                icon={<Settings className="h-4 w-4 shrink-0" aria-hidden="true" />}
                label="Settings"
                showChevron
              />
            </nav>
          </div>

          {/* Bottom Pinned Quick Sharing Toggle + Runtime Status Card */}
          <div className="shrink-0 px-3 pt-3 pb-3 safe-bottom border-t border-zinc-800/80 space-y-2.5 bg-zinc-950">
            <div className="space-y-1.5">
              <div className="flex items-center justify-between gap-2 px-0.5 text-[0.6875rem]">
                <span className="text-zinc-400 font-medium">Share Compute</span>
                <span
                  className={`font-mono truncate ${
                    isSharingOnHolding ? "text-amber-300" : "text-zinc-400"
                  }`}
                  title={
                    holdingGuardrailSummary
                      ? `Holding on ${holdingGuardrailSummary}`
                      : undefined
                  }
                >
                  {sharingModeSummary}
                </span>
              </div>
              <SegmentedControl
                options={quickSharingOptions}
                value={sharingMode}
                onChange={handleQuickSharingMode}
                size="sm"
                fullWidth
                ariaLabel="Compute sharing mode"
              />
            </div>

            <div
              className={`rounded-xl border overflow-hidden text-xs transition-colors ${
                isServingRemoteCompute
                  ? "border-violet-500/45 bg-violet-500/10"
                  : isComputingLocally
                    ? "border-emerald-500/40 bg-emerald-500/10"
                    : "border-zinc-800 bg-zinc-900/80"
              }`}
            >
              <div className="flex items-stretch border-b border-zinc-800/80">
                <div className="flex-1 min-w-0 flex items-center justify-between gap-2 px-3 py-2.5 min-h-11">
                  <span className="text-zinc-400">Compute</span>
                  {isServingRemoteCompute ? (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-violet-500/20 border border-violet-400/35 text-violet-200 font-medium whitespace-nowrap">
                      <StatusDot tone="violet" pulse />
                      Serving peer
                    </span>
                  ) : isComputingLocally ? (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-emerald-500/20 border border-emerald-400/35 text-emerald-200 font-medium whitespace-nowrap">
                      <StatusDot tone="emerald" pulse />
                      Active local
                    </span>
                  ) : status.lifecycle_state === "IDLE_ELIGIBLE" ||
                    status.lifecycle_state === "MODEL_WARM" ? (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-transparent bg-zinc-800/90 text-emerald-300 font-medium whitespace-nowrap">
                      <StatusDot tone="emerald" />
                      Ready to share
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-transparent bg-zinc-800/60 text-zinc-400 font-medium whitespace-nowrap">
                      <StatusDot tone="neutral" />
                      Idle
                    </span>
                  )}
                </div>
                {isServingRemoteCompute && (
                  <button
                    type="button"
                    onClick={() => void handleTriggerFastYield()}
                    aria-label="Stop serving remote compute"
                    title="Stop serving remote compute on this device"
                    className="aspect-square min-h-11 shrink-0 border-l border-rose-500/35 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 flex items-center justify-center transition"
                  >
                    <Square className="h-3.5 w-3.5 fill-current" aria-hidden="true" />
                  </button>
                )}
              </div>

              <div className="p-3 space-y-2">

              <div className="flex items-center justify-between gap-2 min-h-6">
                <span className="text-zinc-400">Engine</span>
                <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border border-transparent bg-emerald-500/15 text-emerald-300 font-medium whitespace-nowrap">
                  <StatusDot tone="emerald" />
                  Active · :{status.daemon_port}
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 min-h-5">
                <span className="text-zinc-400">mTLS Mesh</span>
                <span className="font-mono text-violet-200 truncate">
                  :{status.mesh_port} · {status.online_peers_count} online
                </span>
              </div>

              <div className="flex items-center justify-between gap-2 min-h-6">
                <span className="text-zinc-400">Local LLM</span>
                <span
                  className={`px-2 py-0.5 rounded-full border border-transparent font-medium truncate max-w-[140px] ${
                    sup.state === "ready"
                      ? "bg-violet-500/20 text-violet-200"
                      : sup.state === "starting"
                        ? "bg-amber-500/20 text-amber-200"
                        : sup.state === "error"
                          ? "bg-rose-500/20 text-rose-200"
                          : "bg-zinc-800 text-zinc-400"
                  }`}
                >
                  {sup.state === "ready"
                    ? sup.loaded_model_name || sup.loaded_model_id || "Ready"
                    : sup.state.toUpperCase()}
                </span>
              </div>

              {activeTps != null && (
                <div className="flex items-center justify-between gap-2 pt-1 border-t border-zinc-800/80">
                  <span className="text-zinc-400">Throughput</span>
                  <span className="font-mono text-emerald-300">
                    {activeTps.toFixed(1)} tok/s
                  </span>
                </div>
              )}
              </div>
            </div>
          </div>
        </section>
      )}
    </div>
  );
}

function NavButton({
  active,
  onClick,
  icon,
  label,
  badge,
  collapsed = false,
  badgePulse = false,
  showChevron = false,
}: {
  active: boolean;
  onClick: () => void;
  icon: React.ReactNode;
  label: string;
  badge?: string;
  collapsed?: boolean;
  badgePulse?: boolean;
  showChevron?: boolean;
}) {
  if (collapsed) {
    return (
      <div className="relative w-full">
        <button
          type="button"
          onClick={onClick}
          title={badge ? `${label} (${badge})` : label}
          aria-label={badge ? `${label} (${badge})` : label}
          className={`relative flex items-center justify-center rounded-lg text-sm font-medium transition px-0 py-2.5 min-h-11 w-full ${
            active
              ? "bg-violet-500/15 text-violet-200"
              : "text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/60"
          }`}
        >
          {icon}
        </button>
        {badge && (
          <span
            className={`pointer-events-none absolute -top-1 -right-1 px-1 py-0.5 rounded-full bg-zinc-900 border border-violet-400/40 text-[0.5625rem] leading-none font-mono text-violet-200 shadow-sm ${
              badgePulse ? "animate-pulse" : ""
            }`}
          >
            {badge}
          </span>
        )}
      </div>
    );
  }

  return (
    <button
      type="button"
      onClick={onClick}
      aria-label={badge ? `${label} (${badge})` : label}
      className={`relative flex items-center justify-between gap-2 px-3 py-2.5 min-h-11 rounded-lg text-sm font-medium transition ${
        active
          ? "bg-violet-500/15 text-violet-200"
          : "text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/60"
      }`}
    >
      {active && (
        <span
          aria-hidden="true"
          className="absolute left-0 top-1.5 bottom-1.5 w-[3px] rounded-r-full bg-violet-500"
        />
      )}
      <span className="flex items-center gap-2.5 truncate">
        {icon}
        <span className="truncate">{label}</span>
      </span>
      {(badge || showChevron) && (
        <span className="flex items-center gap-1.5 shrink-0">
          {badge && (
            <span
              className={`hex-badge inline-flex items-center px-1.5 py-0.5 rounded-md text-[0.625rem] font-mono ${
                active
                  ? "bg-violet-500/25 text-violet-200"
                  : "bg-zinc-800 text-zinc-300"
              } ${badgePulse ? "animate-pulse" : ""}`}
            >
              {badge}
            </span>
          )}
          {showChevron && (
            <ChevronRight
              className="h-3.5 w-3.5 text-zinc-500"
              aria-hidden="true"
            />
          )}
        </span>
      )}
    </button>
  );
}

