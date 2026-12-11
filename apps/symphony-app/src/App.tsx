import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  Cpu,
  Download,
  FolderOpen,
  HardDriveDownload,
  KeyRound,
  Laptop,
  Link2,
  Loader2,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Plus,
  Power,
  QrCode,
  Radio,
  RefreshCw,
  Server,
  Settings,
  Share2,
  ShieldCheck,
  Smartphone,
  Sparkles,
  TerminalSquare,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import {
  abortChatGeneration,
  addStaticMeshPeer,
  cancelModelDownload,
  cloneProjectRepository,
  createChatSession,
  deleteChatSession,
  deleteInstalledModel,
  FALLBACK_FLEET,
  FALLBACK_INVENTORY,
  FALLBACK_STATUS,
  fetchFleetOverview,
  fetchFoundationStatus,
  fetchModelsInventory,
  formatBytes,
  generatePairingPreview,
  importLocalGguf,
  isTauriRuntime,
  joinMeshPeer,
  listChatMessages,
  listChatSessions,
  listGoalToolInvocations,
  listWorkspaces,
  loadLocalModel,
  pickProjectFolder,
  registerWorkspace,
  removePairedPeer,
  removeStaticMeshPeer,
  removeWorkspace,
  requestAndroidBatteryExemption,
  sendChatMessage,
  setAndroidForegroundServiceEnabled,
  setAutostartEnabled,
  startCatalogDownload,
  startCustomDownload,
  subscribeChatDeltas,
  subscribeChatTitleUpdates,
  subscribeChatToolEvents,
  syncMeshPeers,
  triggerFastYield,
  unloadLocalModel,
  updateIdlePolicy,
} from "./api";
import type {
  AgentMessage,
  ChatSession,
  FleetOverviewSnapshot,
  FoundationStatus,
  HardwareFitBadge,
  IdlePolicyConfig,
  LiveStreamBlock,
  ModelsInventorySnapshot,
  PairingPreview,
  QueuedPrompt,
  RegisteredWorkspace,
  ToolInvocationRecord,
  ThinkingLevel,
} from "./types";
import {
  OrchestrateView,
  type OrchestrateComposeMode,
  type ProjectAddMode,
} from "./components/OrchestrateView";
import {
  appendLiveTextDelta,
  applyLiveToolEvent,
} from "./orchestrateTimeline";
import { SkillsView } from "./components/SkillsView";
import { SettingsView } from "./components/SettingsView";
import { SharingView, resolveSharingMode } from "./components/SharingView";
import {
  applyThemeToDocument,
  loadThemePreference,
  resolveTheme,
  saveThemePreference,
  type ResolvedTheme,
  type ThemePreference,
} from "./theme";

type NavSection =
  | "orchestrate"
  | "models"
  | "skills"
  | "sharing"
  | "network"
  | "settings";
type PairingWizardTab = "host" | "join";

const SIDEBAR_COLLAPSED_STORAGE_KEY = "symphony.sidebarCollapsed";
const THINKING_LEVEL_STORAGE_KEY = "symphony.thinkingLevel";
const EMPTY_MESSAGES: AgentMessage[] = [];
const EMPTY_TOOL_INVOCATIONS: ToolInvocationRecord[] = [];
const EMPTY_LIVE_STREAM_BLOCKS: LiveStreamBlock[] = [];

function loadThinkingLevel(): ThinkingLevel {
  try {
    const raw = window.localStorage.getItem(THINKING_LEVEL_STORAGE_KEY);
    if (
      raw === "auto" ||
      raw === "off" ||
      raw === "low" ||
      raw === "medium" ||
      raw === "high"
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

export default function App() {
  const [section, setSection] = useState<NavSection>("orchestrate");
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() =>
    loadSidebarCollapsed(),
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

  useEffect(() => {
    saveThemePreference(themePreference);
    setResolvedTheme(applyThemeToDocument(themePreference));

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
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [bannerSuccess, setBannerSuccess] = useState<string | null>(null);

  // Projects & shared chat state
  const [projects, setProjects] = useState<RegisteredWorkspace[]>([]);
  const [expandedProjectIds, setExpandedProjectIds] = useState<
    Record<string, boolean>
  >({});
  const [activeProjectId, setActiveProjectId] = useState<string | null>(null);
  const [projectAddMode, setProjectAddMode] = useState<ProjectAddMode>("none");
  const [cloneRepoUrl, setCloneRepoUrl] = useState("");
  const [cloneDestDir, setCloneDestDir] = useState("");
  const [manualFolderPath, setManualFolderPath] = useState("");
  const [isProjectBusy, setIsProjectBusy] = useState(false);

  const [sessions, setSessions] = useState<ChatSession[]>([]);
  const [activeGoalId, setActiveGoalId] = useState<string | null>(null);
  const [messagesByGoal, setMessagesByGoal] = useState<
    Record<string, AgentMessage[]>
  >({});
  const [toolInvocationsByGoal, setToolInvocationsByGoal] = useState<
    Record<string, ToolInvocationRecord[]>
  >({});
  const [liveStreamBlocksByGoal, setLiveStreamBlocksByGoal] = useState<
    Record<string, LiveStreamBlock[]>
  >({});
  const [selectedModelId, setSelectedModelId] = useState<string>("");
  const [targetNodeId, setTargetNodeId] = useState<string>("auto");
  const [promptInput, setPromptInput] = useState("");
  const [generatingGoalIds, setGeneratingGoalIds] = useState<
    Record<string, boolean>
  >({});
  const messages =
    (activeGoalId ? messagesByGoal[activeGoalId] : undefined) ?? EMPTY_MESSAGES;
  const toolInvocations =
    (activeGoalId ? toolInvocationsByGoal[activeGoalId] : undefined) ??
    EMPTY_TOOL_INVOCATIONS;
  const liveStreamBlocks =
    (activeGoalId ? liveStreamBlocksByGoal[activeGoalId] : undefined) ??
    EMPTY_LIVE_STREAM_BLOCKS;
  const isGenerating = Boolean(activeGoalId && generatingGoalIds[activeGoalId]);
  const isAnyGenerating = Object.keys(generatingGoalIds).length > 0;
  const [lastTurnTps, setLastTurnTps] = useState<number | null>(null);
  const [lastRoutedLabel, setLastRoutedLabel] = useState<string | null>(null);
  const [orchestrateRailOpen, setOrchestrateRailOpen] = useState(true);
  const [composeMode, setComposeMode] = useState<OrchestrateComposeMode>("agent");
  const [thinkingLevel, setThinkingLevelState] =
    useState<ThinkingLevel>(loadThinkingLevel);
  const setThinkingLevel = useCallback((level: ThinkingLevel) => {
    setThinkingLevelState(level);
    try {
      window.localStorage.setItem(THINKING_LEVEL_STORAGE_KEY, level);
    } catch {
      // ignore storage access errors
    }
  }, []);
  const [routePopoverOpen, setRoutePopoverOpen] = useState(false);
  const [modelPopoverOpen, setModelPopoverOpen] = useState(false);

  // Models & Daemon actions state
  const [isModelBusy, setIsModelBusy] = useState<string | null>(null);
  const [isServiceBusy, setIsServiceBusy] = useState(false);
  const [customUrl, setCustomUrl] = useState("");
  const [customName, setCustomName] = useState("");
  const [customSha256, setCustomSha256] = useState("");
  const [localGgufPath, setLocalGgufPath] = useState("");
  const [modelsRuntimeOpen, setModelsRuntimeOpen] = useState(false);
  const [expandedModelIds, setExpandedModelIds] = useState<
    Record<string, boolean>
  >({});
  const [confirmDeleteModelId, setConfirmDeleteModelId] = useState<
    string | null
  >(null);
  const [catalogFilter, setCatalogFilter] = useState<"all" | "fits" | "lan">(
    "all",
  );
  const [customUrlOpen, setCustomUrlOpen] = useState(false);
  const [importLocalOpen, setImportLocalOpen] = useState(false);

  // Network & Pairing Wizard state
  const [wizardTab, setWizardTab] = useState<PairingWizardTab>("host");
  const [pairingPanelOpen, setPairingPanelOpen] = useState(false);
  const [pairing, setPairing] = useState<PairingPreview | null>(null);
  const [pairingNowMs, setPairingNowMs] = useState(() => Date.now());
  const [isMeshBusy, setIsMeshBusy] = useState(false);
  const [joinEndpoint, setJoinEndpoint] = useState("");
  const [joinPin, setJoinPin] = useState("");
  const [joinExpectedFp, setJoinExpectedFp] = useState("");
  const [joinQrUri, setJoinQrUri] = useState("");
  const [staticPeerInput, setStaticPeerInput] = useState("");
  const [expandedPeerIds, setExpandedPeerIds] = useState<
    Record<string, boolean>
  >({});
  const [confirmRevokeNodeId, setConfirmRevokeNodeId] = useState<string | null>(
    null,
  );
  const [networkNearbyOpen, setNetworkNearbyOpen] = useState(false);
  const [networkStaticPeersOpen, setNetworkStaticPeersOpen] = useState(false);
  const [mobileProjectsOpen, setMobileProjectsOpen] = useState(false);
  const [copiedDeviceField, setCopiedDeviceField] = useState<string | null>(
    null,
  );
  const [queuedPromptsByGoal, setQueuedPromptsByGoal] = useState<
    Record<string, QueuedPrompt[]>
  >({});

  const chatEndRef = useRef<HTMLDivElement | null>(null);
  const composerControlsRef = useRef<HTMLDivElement | null>(null);
  const activeGoalRef = useRef<string | null>(null);
  activeGoalRef.current = activeGoalId;
  const generatingGoalIdsRef = useRef<Record<string, boolean>>({});
  generatingGoalIdsRef.current = generatingGoalIds;
  const queuedPromptsByGoalRef = useRef<Record<string, QueuedPrompt[]>>({});
  queuedPromptsByGoalRef.current = queuedPromptsByGoal;
  const abortedGoalIdsRef = useRef<Set<string>>(new Set());
  const sessionsEpochRef = useRef<number>(0);
  const pendingDeleteGoalIdsRef = useRef<Set<string>>(new Set());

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
        setSelectedModelId((prev) => prev || inv.supervisor.loaded_model_id!);
      } else if (inv.installed.length > 0) {
        setSelectedModelId((prev) => prev || inv.installed[0].model_id);
      }
    } catch (err) {
      console.error("Failed refreshing Symphony state:", err);
    }
  }, []);

  const refreshProjects = useCallback(async () => {
    try {
      const list = await listWorkspaces();
      setProjects(list);
      if (list.length > 0) {
        setActiveProjectId((prev) =>
          prev && list.some((p) => p.id === prev) ? prev : list[0].id,
        );
        setExpandedProjectIds((prev) => {
          if (Object.keys(prev).length > 0) return prev;
          return { [list[0].id]: true };
        });
      } else {
        setActiveProjectId(null);
      }
    } catch (err) {
      console.error("Failed loading projects:", err);
    }
  }, []);

  const refreshSessions = useCallback(async () => {
    const reqEpoch = sessionsEpochRef.current;
    try {
      const list = await listChatSessions();
      if (reqEpoch !== sessionsEpochRef.current) return;
      const filtered = list.filter(
        (s) => !pendingDeleteGoalIdsRef.current.has(s.id),
      );
      setSessions(filtered);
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
    }
  }, []);

  useEffect(() => {
    void refreshAll();
    void refreshProjects();
    void refreshSessions();
  }, [refreshAll, refreshProjects, refreshSessions]);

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
      .catch((err) => console.error("Failed loading messages:", err));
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
        .catch((err) => console.error("Failed loading tool invocations:", err));
    } else {
      setToolInvocationsByGoal((prev) =>
        targetGoal in prev ? prev : { ...prev, [targetGoal]: [] },
      );
    }
    return () => {
      cancelled = true;
    };
  }, [activeGoalId, status.daemon_port]);

  // Subscribe to live streaming deltas, tool events, and LLM-generated chat titles from Tauri IPC
  useEffect(() => {
    let cancelled = false;
    let unlistenDelta: (() => void) | null = null;
    let unlistenTitle: (() => void) | null = null;
    let unlistenTool: (() => void) | null = null;
    subscribeChatDeltas((payload) => {
      if (!cancelled) {
        setLiveStreamBlocksByGoal((prev) => ({
          ...prev,
          [payload.goal_id]: appendLiveTextDelta(
            prev[payload.goal_id] ?? [],
            payload.delta,
          ),
        }));
      }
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
      if (cancelled) return;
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
    return () => {
      cancelled = true;
      if (unlistenDelta) unlistenDelta();
      if (unlistenTitle) unlistenTitle();
      if (unlistenTool) unlistenTool();
    };
  }, []);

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
    const timer = window.setInterval(() => {
      void refreshAll();
      void refreshProjects();
      void refreshSessions();
      const polledGoalId = activeGoalRef.current;
      if (polledGoalId && !generatingGoalIdsRef.current[polledGoalId]) {
        listChatMessages(polledGoalId)
          .then((fetched) => {
            if (!generatingGoalIdsRef.current[polledGoalId]) {
              setMessagesByGoal((prev) => ({
                ...prev,
                [polledGoalId]: fetched,
              }));
            }
          })
          .catch(() => {});
        listGoalToolInvocations(status.daemon_port, polledGoalId)
          .then((fetched) => {
            if (!generatingGoalIdsRef.current[polledGoalId]) {
              setToolInvocationsByGoal((prev) => ({
                ...prev,
                [polledGoalId]: fetched,
              }));
            }
          })
          .catch(() => {});
      }
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [hasActiveDownloads, refreshAll, refreshProjects, refreshSessions, status.daemon_port]);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages, liveStreamBlocks, toolInvocations]);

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
    if (!pairing || section !== "network") return;
    setPairingNowMs(Date.now());
    const timer = window.setInterval(() => {
      setPairingNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [pairing, section]);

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

  function handleCopyDeviceField(field: string, value: string) {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(value);
    }
    setCopiedDeviceField(field);
    window.setTimeout(() => {
      setCopiedDeviceField((prev) => (prev === field ? null : prev));
    }, 1800);
  }

  async function handlePatchIdlePolicy(patch: Partial<IdlePolicyConfig>) {
    setBannerError(null);
    try {
      const current = fleet.local_node.idle_policy;
      const nextPolicy: IdlePolicyConfig = { ...current, ...patch };
      const updated = await updateIdlePolicy(nextPolicy);
      setStatus((prev) => ({
        ...prev,
        idle: updated,
        lifecycle_state: updated.state,
        share_enabled: updated.policy.share_enabled,
      }));
      setFleet((prev) => ({
        ...prev,
        local_node: {
          ...prev.local_node,
          idle_policy: updated.policy,
          idle_status: updated,
        },
      }));
      if (isTauriRuntime()) {
        await refreshAll();
      }
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleTriggerFastYield() {
    setBannerError(null);
    try {
      const res = await triggerFastYield();
      if (res.yielded) {
        setBannerSuccess(
          `Stopped active task in ${res.yielded.abort_latency_ms}ms.`,
        );
      } else {
        setBannerSuccess("No active task to stop — status refreshed.");
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleGeneratePairing() {
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      const ticket = await generatePairingPreview();
      setPairing(ticket);
      setPairingNowMs(Date.now());
      setWizardTab("host");
      setPairingPanelOpen(true);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleJoinByPin(e: React.FormEvent) {
    e.preventDefault();
    if (!joinEndpoint.trim() || !joinPin.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsMeshBusy(true);
    try {
      const peer = await joinMeshPeer({
        method: "endpoint_pin",
        endpoint: joinEndpoint.trim(),
        pin_code: joinPin.trim(),
        expected_mesh_fingerprint: joinExpectedFp.trim() || null,
      });
      setJoinPin("");
      setJoinExpectedFp("");
      setPairingPanelOpen(false);
      setBannerSuccess(
        `Paired with ${peer.display_name} (${peer.node_id}) over mutual TLS 1.3!`,
      );
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleJoinByQrUri(e: React.FormEvent) {
    e.preventDefault();
    if (!joinQrUri.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsMeshBusy(true);
    try {
      const peer = await joinMeshPeer({
        method: "qr_uri",
        qr_uri: joinQrUri.trim(),
      });
      setJoinQrUri("");
      setPairingPanelOpen(false);
      setBannerSuccess(
        `Paired with ${peer.display_name} (${peer.node_id}) via QR enrollment!`,
      );
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleSyncFleet() {
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      const updated = await syncMeshPeers();
      setFleet(updated);
      await Promise.all([refreshAll(), refreshProjects(), refreshSessions()]);
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleRemovePeer(nodeId: string, name: string) {
    setBannerError(null);
    try {
      await removePairedPeer(nodeId);
      setConfirmRevokeNodeId(null);
      if (targetNodeId === nodeId) {
        setTargetNodeId("auto");
      }
      setBannerSuccess(`Unpaired ${name} and revoked its mTLS certificate.`);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleAddStaticPeer(e: React.FormEvent) {
    e.preventDefault();
    if (!staticPeerInput.trim()) return;
    setBannerError(null);
    setIsMeshBusy(true);
    try {
      await addStaticMeshPeer(staticPeerInput.trim());
      setStaticPeerInput("");
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsMeshBusy(false);
    }
  }

  async function handleRemoveStaticPeer(ep: string) {
    setBannerError(null);
    try {
      await removeStaticMeshPeer(ep);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  function toggleProjectExpanded(projectId: string) {
    setExpandedProjectIds((prev) => ({
      ...prev,
      [projectId]: !prev[projectId],
    }));
    setActiveProjectId(projectId);
  }

  async function handleSelectProjectFolder() {
    if (!canCreateProjects) {
      setBannerError(
        "Only orchestrating devices (desktops and laptops) can create projects.",
      );
      return;
    }
    setBannerError(null);
    setBannerSuccess(null);
    if (!isTauriRuntime()) {
      setProjectAddMode("manual_folder");
      return;
    }
    setIsProjectBusy(true);
    try {
      const picked = await pickProjectFolder();
      if (!picked) {
        return;
      }
      const ws = await registerWorkspace(picked);
      setProjects((prev) => {
        const filtered = prev.filter((p) => p.id !== ws.id);
        return [...filtered, ws];
      });
      setActiveProjectId(ws.id);
      setExpandedProjectIds((prev) => ({ ...prev, [ws.id]: true }));
      const matchingSession = sessions.find((s) => s.workspace_id === ws.id);
      if (activeSession?.workspace_id !== ws.id) {
        setActiveGoalId(matchingSession?.id ?? null);
      }
      setProjectAddMode("none");
      setBannerSuccess(
        `Added project "${ws.name}" and synced it across your connected network.`,
      );
      await refreshAll();
    } catch (err) {
      const msg = String(err);
      if (msg.includes("manually")) {
        setProjectAddMode("manual_folder");
      }
      setBannerError(msg);
    } finally {
      setIsProjectBusy(false);
    }
  }

  async function handleAddManualFolder(e: React.FormEvent) {
    e.preventDefault();
    if (!canCreateProjects || !manualFolderPath.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsProjectBusy(true);
    try {
      const ws = await registerWorkspace(manualFolderPath.trim());
      setProjects((prev) => {
        const filtered = prev.filter((p) => p.id !== ws.id);
        return [...filtered, ws];
      });
      setActiveProjectId(ws.id);
      setExpandedProjectIds((prev) => ({ ...prev, [ws.id]: true }));
      const matchingSession = sessions.find((s) => s.workspace_id === ws.id);
      if (activeSession?.workspace_id !== ws.id) {
        setActiveGoalId(matchingSession?.id ?? null);
      }
      setManualFolderPath("");
      setProjectAddMode("none");
      setBannerSuccess(
        `Added project "${ws.name}" and synced it across your connected network.`,
      );
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsProjectBusy(false);
    }
  }

  async function handleBrowseCloneDest() {
    if (!isTauriRuntime()) return;
    try {
      const picked = await pickProjectFolder();
      if (picked) {
        setCloneDestDir(picked);
      }
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleCloneProjectRepo(e: React.FormEvent) {
    e.preventDefault();
    if (!canCreateProjects || !cloneRepoUrl.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsProjectBusy(true);
    try {
      const ws = await cloneProjectRepository(
        cloneRepoUrl.trim(),
        cloneDestDir.trim() || undefined,
      );
      setProjects((prev) => {
        const filtered = prev.filter((p) => p.id !== ws.id);
        return [...filtered, ws];
      });
      setActiveProjectId(ws.id);
      setExpandedProjectIds((prev) => ({ ...prev, [ws.id]: true }));
      const matchingSession = sessions.find((s) => s.workspace_id === ws.id);
      if (activeSession?.workspace_id !== ws.id) {
        setActiveGoalId(matchingSession?.id ?? null);
      }
      setCloneRepoUrl("");
      setCloneDestDir("");
      setProjectAddMode("none");
      setBannerSuccess(
        `Cloned "${ws.name}" to ${ws.root_path} and synced it across your connected network.`,
      );
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsProjectBusy(false);
    }
  }

  async function handleRemoveProject(project: RegisteredWorkspace) {
    if (!canCreateProjects) return;
    setBannerError(null);
    try {
      await removeWorkspace(project.id);
      const remaining = projects.filter((p) => p.id !== project.id);
      const nextProjectId =
        activeProjectId === project.id
          ? (remaining[0]?.id ?? null)
          : activeProjectId;
      setProjects(remaining);
      if (activeProjectId === project.id) {
        setActiveProjectId(nextProjectId);
      }
      if (activeSession?.workspace_id === project.id) {
        const nextSession = nextProjectId
          ? (sessions.find((s) => s.workspace_id === nextProjectId) ?? null)
          : null;
        setActiveGoalId(nextSession?.id ?? null);
      }
      await refreshSessions();
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleCreateSession(projectId?: string | null) {
    try {
      setBannerError(null);
      const targetProjectId =
        projectId !== undefined ? projectId : activeProjectId;
      const created = await createChatSession("New Chat", targetProjectId);
      setSessions((prev) => [created, ...prev]);
      setMessagesByGoal((prev) => ({ ...prev, [created.id]: [] }));
      setToolInvocationsByGoal((prev) => ({ ...prev, [created.id]: [] }));
      setLiveStreamBlocksByGoal((prev) => ({ ...prev, [created.id]: [] }));
      setActiveGoalId(created.id);
      if (targetProjectId) {
        setActiveProjectId(targetProjectId);
        setExpandedProjectIds((prev) => ({
          ...prev,
          [targetProjectId]: true,
        }));
      }
      setMobileProjectsOpen(false);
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
    setLiveStreamBlocksByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setGeneratingGoalIds((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      return next;
    });
    setQueuedPromptsByGoal((prev) => {
      if (!(goalId in prev)) return prev;
      const next = { ...prev };
      delete next[goalId];
      queuedPromptsByGoalRef.current = next;
      return next;
    });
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

  async function dispatchChatPrompt(
    initialGoalId: string | null,
    text: string,
    opts?: {
      composeMode?: "chat" | "plan" | "agent";
      targetNodeId?: string;
      thinkingLevel?: ThinkingLevel;
      clearInput?: boolean;
    },
  ) {
    const effectiveMode = opts?.composeMode ?? composeMode;
    const effectiveTargetNode = opts?.targetNodeId ?? targetNodeId;
    const effectiveThinking = opts?.thinkingLevel ?? thinkingLevel;

    setBannerError(null);
    setBannerSuccess(null);
    setRoutePopoverOpen(false);
    setModelPopoverOpen(false);

    let targetGoalId: string | null = initialGoalId;
    try {
      if (!targetGoalId) {
        const initialTitle = isTauriRuntime()
          ? "New Chat"
          : text.length > 44
            ? `${text.slice(0, 44)}…`
            : text;
        const targetProjectId = activeProjectId ?? projects[0]?.id ?? null;
        const created = await createChatSession(initialTitle, targetProjectId);
        setSessions((prev) => [created, ...prev]);
        setMessagesByGoal((prev) => ({ ...prev, [created.id]: [] }));
        setToolInvocationsByGoal((prev) => ({ ...prev, [created.id]: [] }));
        setActiveGoalId(created.id);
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
      abortedGoalIdsRef.current.delete(goalId);
      const optimisticUser: AgentMessage = {
        id: `optimistic-${Date.now()}`,
        goal_id: goalId,
        task_id: null,
        sender_role: "user",
        sender_node_id: status.node_id,
        content: text,
        created_at: new Date().toISOString(),
      };
      setMessagesByGoal((prev) => ({
        ...prev,
        [goalId]: [...(prev[goalId] ?? []), optimisticUser],
      }));
      if (opts?.clearInput) {
        setPromptInput("");
      }
      setLiveStreamBlocksByGoal((prev) => ({ ...prev, [goalId]: [] }));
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

      // Only send `selectedModelId` hint when targeting local execution (or when local has models).
      const isRemoteExplicit =
        effectiveTargetNode !== "auto" &&
        effectiveTargetNode !== "local" &&
        effectiveTargetNode !== status.node_id;
      const modelHint = isRemoteExplicit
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
      );
      setLastTurnTps(turn.tok_per_sec);
      if (turn.routed_display_name) {
        setLastRoutedLabel(`${turn.routed_display_name} · ${turn.model_id}`);
      }
      if (!pendingDeleteGoalIdsRef.current.has(goalId)) {
        const [freshMessages, freshTools] = await Promise.all([
          listChatMessages(goalId),
          listGoalToolInvocations(status.daemon_port, goalId).catch(
            () => [] as ToolInvocationRecord[],
          ),
        ]);
        if (!pendingDeleteGoalIdsRef.current.has(goalId)) {
          setMessagesByGoal((prev) => ({ ...prev, [goalId]: freshMessages }));
          setToolInvocationsByGoal((prev) => ({ ...prev, [goalId]: freshTools }));
        }
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      if (targetGoalId) {
        const finishedGoalId = targetGoalId;
        const nextGenerating = { ...generatingGoalIdsRef.current };
        delete nextGenerating[finishedGoalId];
        generatingGoalIdsRef.current = nextGenerating;
        setGeneratingGoalIds((prev) => {
          if (!(finishedGoalId in prev)) return prev;
          const next = { ...prev };
          delete next[finishedGoalId];
          return next;
        });
        setLiveStreamBlocksByGoal((prev) => {
          if (!(finishedGoalId in prev)) return prev;
          const next = { ...prev };
          delete next[finishedGoalId];
          return next;
        });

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

  async function handleSendPrompt() {
    const text = promptInput.trim();
    if (!text) return;
    if (activeGoalId && generatingGoalIdsRef.current[activeGoalId]) {
      enqueuePromptForGoal(activeGoalId, text);
      setPromptInput("");
      return;
    }
    await dispatchChatPrompt(activeGoalId, text, { clearInput: true });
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

  async function handleStopGeneration() {
    if (!activeGoalId) return;
    abortedGoalIdsRef.current.add(activeGoalId);
    await abortChatGeneration(activeGoalId);
  }

  async function handleLoadModel(modelId: string) {
    setBannerError(null);
    setIsModelBusy(modelId);
    try {
      await loadLocalModel(modelId);
      setSelectedModelId(modelId);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleUnloadModel() {
    setBannerError(null);
    setIsModelBusy("__unload__");
    try {
      await unloadLocalModel();
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleCatalogDownload(modelId: string) {
    setBannerError(null);
    try {
      await startCatalogDownload(modelId);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleCustomDownload(e: React.FormEvent) {
    e.preventDefault();
    if (!customUrl.trim()) return;
    setBannerError(null);
    setIsModelBusy("__custom_dl__");
    try {
      await startCustomDownload({
        url: customUrl.trim(),
        display_name: customName.trim() || null,
        expected_sha256: customSha256.trim() || null,
      });
      setCustomUrl("");
      setCustomName("");
      setCustomSha256("");
      setCustomUrlOpen(false);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleImportLocal(e: React.FormEvent) {
    e.preventDefault();
    if (!localGgufPath.trim()) return;
    setBannerError(null);
    setIsModelBusy("__import__");
    try {
      const imported = await importLocalGguf(localGgufPath.trim());
      setLocalGgufPath("");
      setSelectedModelId(imported.model_id);
      setImportLocalOpen(false);
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleDeleteModel(modelId: string) {
    setBannerError(null);
    setIsModelBusy(`__delete__:${modelId}`);
    try {
      await deleteInstalledModel(modelId);
      setConfirmDeleteModelId(null);
      if (selectedModelId === modelId) {
        setSelectedModelId("");
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsModelBusy(null);
    }
  }

  async function handleToggleAutostart() {
    setBannerError(null);
    setIsServiceBusy(true);
    try {
      const next = !status.autostart_enabled;
      const actual = await setAutostartEnabled(next);
      setStatus((prev) => ({ ...prev, autostart_enabled: actual }));
      setBannerSuccess(
        actual
          ? "Symphony will launch automatically at login."
          : "Launch at login disabled.",
      );
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsServiceBusy(false);
    }
  }

  async function handleToggleAndroidFgs() {
    setBannerError(null);
    setIsServiceBusy(true);
    try {
      const next = !(status.android_runtime?.service_running ?? false);
      await setAndroidForegroundServiceEnabled(next);
      setBannerSuccess(
        next
          ? "Started Symphony Android Foreground Service (persistent notification active)."
          : "Stopped Symphony Android Foreground Service and released idle locks.",
      );
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsServiceBusy(false);
    }
  }

  async function handleRequestDozeExemption() {
    setBannerError(null);
    try {
      const launched = await requestAndroidBatteryExemption();
      if (launched) {
        setBannerSuccess(
          "Opened Android battery optimization opt-in for uninterrupted overnight idle compute.",
        );
      }
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  const sup = inventory.supervisor;
  const activeTps = lastTurnTps ?? sup.last_tok_per_sec;
  const sharingMode = resolveSharingMode(fleet.local_node.idle_policy);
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
  const isAndroidHost =
    status.os === "android" ||
    status.platform === "android" ||
    status.android_runtime != null;
  const canCreateProjects = !isAndroidHost;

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

  const activeSession = useMemo(
    () => sessions.find((s) => s.id === activeGoalId) ?? null,
    [sessions, activeGoalId],
  );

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

  return (
    <div
      className={`${
        isOrchestrate ? "h-[100dvh] overflow-hidden" : "min-h-screen"
      } flex flex-col md:flex-row bg-zinc-950 text-zinc-100`}
    >
      {/* Desktop Sidebar */}
      <aside
        className={`hidden md:flex md:border-r border-zinc-800/80 bg-zinc-900/50 flex-col justify-between shrink-0 transition-[width] duration-200 ${
          sidebarCollapsed ? "md:w-16 p-2.5" : "md:w-68 p-4"
        }`}
      >
        <div>
          {sidebarCollapsed ? (
            <div className="flex flex-col items-center gap-2 py-1 mb-5">
              <button
                type="button"
                onClick={() => setSidebarCollapsed(false)}
                className="h-9 w-9 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300 hover:bg-violet-500/30 transition"
                title="Symphony — Expand sidebar"
                aria-label="Expand sidebar"
              >
                <Radio className="h-5 w-5" />
              </button>
              <button
                type="button"
                onClick={() => setSidebarCollapsed(false)}
                className="p-1.5 rounded-lg border border-zinc-800/80 bg-zinc-900/80 hover:border-zinc-700 text-zinc-400 hover:text-zinc-100 transition"
                title="Expand sidebar"
                aria-label="Expand sidebar"
              >
                <PanelLeftOpen className="h-3.5 w-3.5" />
              </button>
            </div>
          ) : (
            <div className="flex items-center justify-between gap-2 px-1 py-1 mb-6">
              <div className="flex items-center gap-3 min-w-0">
                <div className="h-9 w-9 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300 shrink-0">
                  <Radio className="h-5 w-5" />
                </div>
                <div className="min-w-0">
                  <h1 className="font-semibold tracking-tight text-base truncate">
                    Symphony
                  </h1>
                  <p className="text-xs text-zinc-400 truncate">
                    Local Compute Mesh · v0.1
                  </p>
                </div>
              </div>
              <button
                type="button"
                onClick={() => setSidebarCollapsed(true)}
                className="p-1.5 rounded-lg border border-transparent hover:border-zinc-700/80 hover:bg-zinc-800/60 text-zinc-400 hover:text-zinc-100 transition shrink-0"
                title="Collapse sidebar"
                aria-label="Collapse sidebar"
              >
                <PanelLeftClose className="h-4 w-4" />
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
              icon={<TerminalSquare className="h-4 w-4 shrink-0" />}
              label="Orchestrate"
              collapsed={sidebarCollapsed}
            />
            <NavButton
              active={section === "models"}
              onClick={() => setSection("models")}
              icon={<HardDriveDownload className="h-4 w-4 shrink-0" />}
              label="Models"
              collapsed={sidebarCollapsed}
              badgePulse={hasActiveDownloads}
              badge={
                hasActiveDownloads
                  ? "DL"
                  : inventory.installed.length > 0
                    ? String(inventory.installed.length)
                    : undefined
              }
            />
            <NavButton
              active={section === "skills"}
              onClick={() => setSection("skills")}
              icon={<Sparkles className="h-4 w-4 shrink-0" />}
              label="Intelligence"
              collapsed={sidebarCollapsed}
              badge="16+"
            />
            <NavButton
              active={section === "sharing"}
              onClick={() => setSection("sharing")}
              icon={<Share2 className="h-4 w-4 shrink-0" />}
              label="Sharing"
              collapsed={sidebarCollapsed}
              badgePulse={isServingRemoteCompute}
              badge={sharingBadge}
            />
            <NavButton
              active={section === "network"}
              onClick={() => setSection("network")}
              icon={<Cpu className="h-4 w-4 shrink-0" />}
              label="Network"
              collapsed={sidebarCollapsed}
              badge={
                fleet.paired_peers.length > 0
                  ? `${status.online_peers_count}/${fleet.paired_peers.length}`
                  : undefined
              }
            />
            <NavButton
              active={section === "settings"}
              onClick={() => setSection("settings")}
              icon={<Settings className="h-4 w-4 shrink-0" />}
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
              onClick={() => setSidebarCollapsed(false)}
              className={`h-10 w-10 rounded-xl border flex items-center justify-center transition ${
                isServingRemoteCompute
                  ? "border-violet-500/50 bg-violet-950/30 hover:bg-violet-950/50"
                  : isComputingLocally
                    ? "border-emerald-500/40 bg-emerald-950/25 hover:bg-emerald-950/40"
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
              <span
                className={`h-2.5 w-2.5 rounded-full ${
                  isServingRemoteCompute
                    ? "bg-violet-400 animate-pulse"
                    : isComputingLocally
                      ? "bg-emerald-400 animate-pulse"
                      : "bg-emerald-400"
                }`}
              />
            </button>
          </div>
        ) : (
          <div
            className={`hidden md:block mt-6 rounded-xl border p-3.5 text-xs space-y-2.5 transition ${
              isServingRemoteCompute
                ? "border-violet-500/50 bg-violet-950/20"
                : isComputingLocally
                  ? "border-emerald-500/40 bg-emerald-950/15"
                  : "border-zinc-800 bg-zinc-900/80"
            }`}
          >
            <div className="flex items-center justify-between gap-2 pb-2 border-b border-zinc-800/80">
              <span className="text-zinc-400">Compute</span>
              {isServingRemoteCompute ? (
                <div className="flex items-center gap-1.5 min-w-0">
                  <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-violet-500/20 border border-violet-400/35 text-violet-200 font-medium">
                    <span className="h-1.5 w-1.5 rounded-full bg-violet-400 animate-pulse" />
                    Serving peer
                  </span>
                  <button
                    type="button"
                    onClick={() => void handleTriggerFastYield()}
                    className="px-1.5 py-0.5 rounded-md border border-rose-500/40 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-[10px] font-medium transition"
                    title="Stop serving remote compute on this device"
                  >
                    Stop
                  </button>
                </div>
              ) : isComputingLocally ? (
                <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-emerald-500/20 border border-emerald-400/35 text-emerald-200 font-medium">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse" />
                  Active local
                </span>
              ) : status.lifecycle_state === "IDLE_ELIGIBLE" ||
                status.lifecycle_state === "MODEL_WARM" ? (
                <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-zinc-800/90 text-emerald-300 font-medium">
                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                  Ready to share
                </span>
              ) : (
                <span className="text-zinc-500 font-medium">Idle</span>
              )}
            </div>

            <div className="flex items-center justify-between gap-2">
              <span className="text-zinc-400">Engine</span>
              <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-300 font-medium">
                <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                Active · :{status.daemon_port}
              </span>
            </div>

            <div className="flex items-center justify-between gap-2">
              <span className="text-zinc-400">mTLS Mesh</span>
              <span className="font-mono text-violet-200 truncate">
                :{status.mesh_port} · {status.online_peers_count} online
              </span>
            </div>

            <div className="flex items-center justify-between gap-2">
              <span className="text-zinc-400">Local LLM</span>
              <span
                className={`px-2 py-0.5 rounded-full font-medium truncate max-w-[140px] ${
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

            <div className="flex items-center justify-between gap-2">
              <span className="text-zinc-400">Keystore</span>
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
                <span className="text-zinc-400">Throughput</span>
                <span className="font-mono text-emerald-300">
                  {activeTps.toFixed(1)} tok/s
                </span>
              </div>
            )}
          </div>
        )}
      </aside>

      {/* Mobile Safe-Area Top Header (hidden on Orchestrate, which renders its own unified top bar) */}
      {!isOrchestrate && (
        <div className="md:hidden sticky top-0 z-30 border-b border-zinc-800/90 bg-zinc-950/95 backdrop-blur px-4 pb-2.5 safe-top flex items-center justify-between gap-2">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="h-8 w-8 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300 shrink-0">
              <Radio className="h-4 w-4" />
            </div>
            <div className="min-w-0">
              <div className="text-sm font-semibold text-zinc-100 leading-tight truncate">
                Symphony
              </div>
              <div className="text-[11px] text-violet-300 truncate">
                {electedConductor
                  ? `Conductor: ${electedConductor.display_name}`
                  : `${status.online_peers_count} LAN peer(s) · mTLS 1.3`}
              </div>
            </div>
          </div>
          <div className="flex items-center gap-1.5 shrink-0">
            {isDeviceComputing && (
              <button
                type="button"
                onClick={() =>
                  setSection(isServingRemoteCompute ? "sharing" : "orchestrate")
                }
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[11px] font-medium transition ${
                  isServingRemoteCompute
                    ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
                    : "border-emerald-400/40 bg-emerald-500/20 text-emerald-200"
                }`}
              >
                <span
                  className={`h-1.5 w-1.5 rounded-full animate-pulse ${
                    isServingRemoteCompute ? "bg-violet-400" : "bg-emerald-400"
                  }`}
                />
                {isServingRemoteCompute ? "Serving" : "Computing"}
              </button>
            )}
            <button
              type="button"
              onClick={() => setSection("settings")}
              aria-label="Open settings"
              className={`p-2 rounded-xl border transition shrink-0 ${
                section === "settings"
                  ? "border-violet-500/50 bg-violet-500/20 text-violet-200"
                  : "border-zinc-800 bg-zinc-900/80 text-zinc-300 hover:text-zinc-100"
              }`}
            >
              <Settings className="h-4 w-4" />
            </button>
          </div>
        </div>
      )}

      {/* Main Content */}
      <main
        className={
          isOrchestrate
            ? "flex-1 flex flex-col min-w-0 min-h-0 overflow-hidden pb-[calc(60px+env(safe-area-inset-bottom))] md:pb-0"
            : "flex-1 flex flex-col min-w-0 md:max-h-screen md:overflow-y-auto px-4 pt-4 pb-24 md:p-7"
        }
      >
        {!isOrchestrate && (
          <header className="flex flex-wrap items-center justify-between gap-3 pb-4 md:pb-5 border-b border-zinc-800/80 shrink-0">
            <div>
              <div className="hidden md:flex flex-wrap items-center gap-2 text-xs text-violet-300 font-medium mb-1">
                <ShieldCheck className="h-4 w-4" />
                <span>
                  {electedConductor
                    ? `Conductor: ${electedConductor.display_name}${electedConductor.loaded_model ? ` · ${electedConductor.loaded_model}` : ""} (mTLS 1.3)`
                    : `In-Process Engine · :${status.daemon_port} · Zero-Cloud LAN Mesh`}
                </span>
              </div>
              <h2 className="text-lg md:text-2xl font-semibold tracking-tight">
                {section === "models" && "Models"}
                {section === "skills" && "Intelligence"}
                {section === "sharing" && "Sharing"}
                {section === "network" && "Network"}
                {section === "settings" && "Settings"}
              </h2>
            </div>

            <div className="hidden md:flex items-center gap-2.5">
              {sup.state === "ready" && (
                <button
                  type="button"
                  onClick={handleUnloadModel}
                  disabled={isModelBusy === "__unload__"}
                  className="inline-flex items-center gap-1.5 px-3 py-2 rounded-lg text-xs font-medium border border-zinc-700 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition"
                  title="Stop llama-server and free RAM/VRAM"
                >
                  <Power className="h-3.5 w-3.5 text-rose-400" />
                  Unload Model
                </button>
              )}
            </div>
          </header>
        )}

        {bannerError && (
          <div
            className={`${
              isOrchestrate ? "mx-3 sm:mx-4 mt-3 shrink-0" : "mt-4"
            } rounded-xl border border-rose-500/40 bg-rose-950/30 px-4 py-3 text-xs text-rose-200 flex items-start justify-between gap-3`}
          >
            <div className="flex items-start gap-2">
              <AlertCircle className="h-4 w-4 text-rose-400 shrink-0 mt-0.5" />
              <span className="leading-relaxed">{bannerError}</span>
            </div>
            <button
              type="button"
              onClick={() => setBannerError(null)}
              className="text-rose-300 hover:text-rose-100 shrink-0"
            >
              Dismiss
            </button>
          </div>
        )}

        {bannerSuccess && (
          <div
            className={`${
              isOrchestrate ? "mx-3 sm:mx-4 mt-3 shrink-0" : "mt-4"
            } rounded-xl border border-emerald-500/40 bg-emerald-950/30 px-4 py-3 text-xs text-emerald-200 flex items-start justify-between gap-3`}
          >
            <div className="flex items-start gap-2">
              <CheckCircle2 className="h-4 w-4 text-emerald-400 shrink-0 mt-0.5" />
              <span className="leading-relaxed">{bannerSuccess}</span>
            </div>
            <button
              type="button"
              onClick={() => setBannerSuccess(null)}
              className="text-emerald-300 hover:text-emerald-100 shrink-0"
            >
              Dismiss
            </button>
          </div>
        )}

        {/* 1. ORCHESTRATE VIEW (Calm Studio · Quiet Composer-First) */}
        {section === "orchestrate" && (
          <OrchestrateView
            status={status}
            fleet={fleet}
            inventory={inventory}
            sup={sup}
            electedConductor={electedConductor}
            onlineInferencePeers={onlineInferencePeers}
            canServeRemotely={canServeRemotely}
            canCreateProjects={canCreateProjects}
            isTauri={isTauriRuntime()}
            isServingRemoteCompute={isServingRemoteCompute}
            activeTps={activeTps}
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
            cloneRepoUrl={cloneRepoUrl}
            cloneDestDir={cloneDestDir}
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
            isGenerating={isGenerating}
            generatingGoalIds={generatingGoalIds}
            chatEndRef={chatEndRef}
            composerControlsRef={composerControlsRef}
            onSetSection={setSection}
            onSetProjectAddMode={setProjectAddMode}
            onSetCloneRepoUrl={setCloneRepoUrl}
            onSetCloneDestDir={setCloneDestDir}
            onSetManualFolderPath={setManualFolderPath}
            onSetMobileProjectsOpen={setMobileProjectsOpen}
            onToggleRail={() => setOrchestrateRailOpen((v) => !v)}
            onSetComposeMode={setComposeMode}
            onSetThinkingLevel={setThinkingLevel}
            onSetRoutePopoverOpen={setRoutePopoverOpen}
            onSetModelPopoverOpen={setModelPopoverOpen}
            onSetTargetNodeId={setTargetNodeId}
            onSetSelectedModelId={setSelectedModelId}
            onSetPromptInput={setPromptInput}
            onSetActiveGoalId={setActiveGoalId}
            onSetActiveProjectId={setActiveProjectId}
            onToggleProjectExpanded={toggleProjectExpanded}
            onSelectProjectFolder={() => void handleSelectProjectFolder()}
            onAddManualFolder={handleAddManualFolder}
            onBrowseCloneDest={() => void handleBrowseCloneDest()}
            onCloneProjectRepo={handleCloneProjectRepo}
            onRemoveProject={(proj) => void handleRemoveProject(proj)}
            onCreateSession={(pid) => void handleCreateSession(pid)}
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
            onTriggerFastYield={() => void handleTriggerFastYield()}
          />
        )}

        {section === "skills" && (
          <SkillsView
            daemonPort={status.daemon_port}
            activeWorkspaceId={activeProjectId}
          />
        )}

        {/* 2. MODELS VIEW (B3 · Quiet Card Stack) */}
        {section === "models" &&
          (() => {
            const hw = inventory.hardware;
            const totalDiskBytes = inventory.installed.reduce(
              (acc, m) => acc + m.size_bytes,
              0,
            );
            const activeDownloadIds = new Set(
              inventory.downloads
                .filter(
                  (d) =>
                    d.state === "downloading" ||
                    d.state === "resolving_metadata" ||
                    d.state === "verifying_sha256",
                )
                .map((d) => d.model_id),
            );
            const sortedInstalled = [...inventory.installed].sort((a, b) => {
              const aLoaded =
                sup.state === "ready" && sup.loaded_model_id === a.model_id
                  ? 1
                  : 0;
              const bLoaded =
                sup.state === "ready" && sup.loaded_model_id === b.model_id
                  ? 1
                  : 0;
              if (aLoaded !== bLoaded) return bLoaded - aLoaded;
              return a.display_name.localeCompare(b.display_name);
            });

            const lanAvailableCount = inventory.catalog.filter(
              (c) => !c.is_installed && c.lan_peers && c.lan_peers.length > 0,
            ).length;

            const effectiveFilter =
              catalogFilter === "lan" && lanAvailableCount === 0
                ? "all"
                : catalogFilter;

            const filteredCatalog = inventory.catalog.filter((item) => {
              if (effectiveFilter === "fits") {
                return item.fit_badge !== "too_large";
              }
              if (effectiveFilter === "lan") {
                return (
                  !item.is_installed &&
                  item.lan_peers &&
                  item.lan_peers.length > 0
                );
              }
              return true;
            });

            const heroHeadline =
              sup.state === "ready"
                ? `${sup.loaded_model_name || sup.loaded_model_id || "Local model"} is loaded and ready`
                : sup.state === "starting"
                  ? `Starting ${sup.loaded_model_name || sup.loaded_model_id || "local model"}…`
                  : sup.state === "error"
                    ? "Local inference runtime encountered an error"
                    : inventory.installed.length > 0
                      ? `No model loaded — ${inventory.installed.length} installed locally`
                      : "No models installed yet — choose one below";

            const supPillClass =
              sup.state === "ready"
                ? "bg-emerald-500/15 border-emerald-400/35 text-emerald-200"
                : sup.state === "starting"
                  ? "bg-amber-500/15 border-amber-400/35 text-amber-200"
                  : sup.state === "error"
                    ? "bg-rose-500/15 border-rose-400/35 text-rose-200"
                    : "bg-zinc-800 border-zinc-700 text-zinc-300";

            const supPillLabel =
              sup.state === "ready"
                ? "READY"
                : sup.state === "starting"
                  ? "LOADING"
                  : sup.state === "error"
                    ? "ERROR"
                    : "STANDBY";

            const toggleModelExpanded = (modelId: string) => {
              setExpandedModelIds((prev) => ({
                ...prev,
                [modelId]: !prev[modelId],
              }));
            };

            return (
              <section className="mt-6 space-y-4 max-w-3xl">
                {/* 1. Calm Inference Runtime Hero Card */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="space-y-1 min-w-0">
                      <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
                        <span className="font-medium text-zinc-300">
                          Local Inference
                        </span>
                        <span>·</span>
                        <span className="font-mono">
                          {hw.recommended_backend} ·{" "}
                          {hw.recommended_tier.toUpperCase()} tier
                        </span>
                        {!inventory.llama_server && (
                          <span className="px-1.5 py-0.5 rounded-md bg-amber-500/15 text-amber-300 text-[11px] font-medium">
                            llama-server missing
                          </span>
                        )}
                      </div>
                      <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
                        {heroHeadline}
                      </h3>
                      <p className="text-xs text-zinc-400">
                        {hw.gpu_name} · {(hw.usable_mem_mb / 1024).toFixed(1)} /{" "}
                        {(hw.total_ram_mb / 1024).toFixed(0)} GB usable ·{" "}
                        {formatBytes(totalDiskBytes)} on disk
                        {sup.state === "ready" && sup.last_tok_per_sec != null
                          ? ` · ${sup.last_tok_per_sec.toFixed(1)} tok/s`
                          : ""}
                      </p>
                    </div>

                    <div className="flex flex-wrap items-center gap-2 shrink-0">
                      <span
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[11px] font-mono font-medium ${supPillClass}`}
                      >
                        {sup.state === "ready" && (
                          <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse" />
                        )}
                        {supPillLabel}
                      </span>

                      {sup.state === "ready" && (
                        <button
                          type="button"
                          disabled={isModelBusy === "__unload__"}
                          onClick={handleUnloadModel}
                          className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
                          title="Stop llama-server and free RAM/VRAM"
                        >
                          <Power className="h-3.5 w-3.5 text-rose-400" />
                          Unload
                        </button>
                      )}
                    </div>
                  </div>

                  {sup.last_error && (
                    <div className="rounded-xl border border-rose-500/35 bg-rose-950/25 px-3.5 py-2.5 text-xs text-rose-200 flex items-start gap-2">
                      <AlertCircle className="h-4 w-4 text-rose-400 shrink-0 mt-0.5" />
                      <span className="leading-relaxed">{sup.last_error}</span>
                    </div>
                  )}

                  {/* Collapsible Hardware & Runtime Summary */}
                  <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
                    <button
                      type="button"
                      onClick={() => setModelsRuntimeOpen((prev) => !prev)}
                      className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-zinc-900/50 transition"
                    >
                      <span className="inline-flex items-center gap-2 font-medium text-zinc-200 text-left">
                        <span
                          className={`h-2 w-2 rounded-full shrink-0 ${
                            inventory.llama_server
                              ? "bg-emerald-400"
                              : "bg-amber-400"
                          }`}
                        />
                        {inventory.llama_server
                          ? `llama-server ready (${inventory.llama_server.is_managed ? "Managed" : "System"}) · ${sup.context_length ? `${Math.round(sup.context_length / 1024)}k ctx` : `${hw.recommended_tier} tier`}${sup.pid ? ` · PID ${sup.pid}` : ""}`
                          : "llama-server binary not found — install llama.cpp to run local models"}
                      </span>
                      <span className="inline-flex items-center gap-1 text-zinc-400 shrink-0">
                        {modelsRuntimeOpen ? "Hide" : "Inspect"}
                        {modelsRuntimeOpen ? (
                          <ChevronDown className="h-3.5 w-3.5" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" />
                        )}
                      </span>
                    </button>

                    {modelsRuntimeOpen && (
                      <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 space-y-2.5 text-xs">
                        <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                          <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                            <div className="text-[11px] text-zinc-400">
                              Accelerator
                            </div>
                            <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                              {hw.gpu_name}
                            </div>
                          </div>
                          <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                            <div className="text-[11px] text-zinc-400">
                              Usable / Total
                            </div>
                            <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                              {(hw.usable_mem_mb / 1024).toFixed(1)} /{" "}
                              {(hw.total_ram_mb / 1024).toFixed(0)} GB
                            </div>
                          </div>
                          <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                            <div className="text-[11px] text-zinc-400">
                              Backend &amp; Tier
                            </div>
                            <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                              {hw.recommended_backend} · {hw.recommended_tier}
                            </div>
                          </div>
                          <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                            <div className="text-[11px] text-zinc-400">
                              Supervisor
                            </div>
                            <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                              {sup.endpoint ?? sup.state}
                            </div>
                          </div>
                        </div>

                        <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-3 py-2">
                          <span className="text-zinc-400 shrink-0">
                            llama-server
                          </span>
                          {inventory.llama_server ? (
                            <button
                              type="button"
                              onClick={() =>
                                handleCopyDeviceField(
                                  "llama_bin",
                                  inventory.llama_server!.path,
                                )
                              }
                              className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                              title="Copy binary path"
                            >
                              <span className="truncate">
                                {inventory.llama_server.path}
                              </span>
                              {copiedDeviceField === "llama_bin" ? (
                                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                              ) : (
                                <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                              )}
                            </button>
                          ) : (
                            <span className="font-mono text-amber-300">
                              Not found (install llama.cpp)
                            </span>
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                </div>

                {/* 2. Active / Recent Downloads Queue */}
                {inventory.downloads.length > 0 && (
                  <div className="rounded-2xl border border-violet-500/30 bg-zinc-900/60 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3 flex items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <span className="text-xs font-semibold text-violet-200">
                          Download Queue &amp; SHA-256 Verification
                        </span>
                        <span className="text-[11px] font-mono text-zinc-400">
                          {activeDownloadIds.size} active
                        </span>
                      </div>
                    </div>

                    {inventory.downloads.map((dl) => {
                      const pct =
                        dl.total_bytes && dl.total_bytes > 0
                          ? Math.min(
                              100,
                              Math.round(
                                (dl.bytes_downloaded / dl.total_bytes) * 100,
                              ),
                            )
                          : null;
                      const isRunning = activeDownloadIds.has(dl.model_id);
                      return (
                        <div key={dl.model_id} className="p-4 space-y-2">
                          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                            <div className="flex flex-wrap items-center gap-2 min-w-0">
                              <span className="font-medium text-zinc-100 truncate">
                                {dl.display_name}
                              </span>
                              <span className="px-2 py-0.5 rounded-md bg-zinc-800 text-[10px] font-mono text-zinc-300">
                                {dl.state.replace(/_/g, " ")}
                              </span>
                              {dl.source_peer && (
                                <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-300 text-[11px]">
                                  <Wifi className="h-3 w-3" />
                                  LAN Pull · {dl.source_peer}
                                </span>
                              )}
                            </div>

                            <div className="flex items-center gap-3 shrink-0">
                              <span className="font-mono text-[11px] text-zinc-300">
                                {formatBytes(dl.bytes_downloaded)}
                                {dl.total_bytes
                                  ? ` / ${formatBytes(dl.total_bytes)}`
                                  : ""}
                                {pct !== null ? ` (${pct}%)` : ""}
                                {dl.speed_bps > 0
                                  ? ` · ${formatBytes(dl.speed_bps)}/s`
                                  : ""}
                              </span>
                              {isRunning && (
                                <button
                                  type="button"
                                  onClick={() =>
                                    cancelModelDownload(dl.model_id)
                                  }
                                  className="inline-flex items-center gap-1 text-rose-300 hover:text-rose-200 transition"
                                >
                                  <XCircle className="h-3.5 w-3.5" />
                                  Cancel
                                </button>
                              )}
                            </div>
                          </div>

                          {pct !== null && (
                            <div className="w-full h-1.5 rounded-full bg-zinc-800 overflow-hidden">
                              <div
                                className={`h-full transition-all duration-300 ${
                                  dl.source_peer
                                    ? "bg-emerald-500"
                                    : "bg-violet-500"
                                }`}
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                          )}

                          {dl.error && (
                            <p className="text-xs text-rose-300">{dl.error}</p>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}

                {/* 3. Installed Local Models (Grouped Quiet Card) */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                  <div className="px-4 py-3 flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <span className="text-xs font-semibold text-zinc-200 truncate">
                        Installed Models
                      </span>
                      <span className="text-[11px] font-mono text-zinc-400 shrink-0">
                        {inventory.installed.length} local ·{" "}
                        {formatBytes(totalDiskBytes)}
                      </span>
                    </div>
                    {sup.state === "ready" && (
                      <button
                        type="button"
                        onClick={() => setSection("orchestrate")}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition shrink-0"
                      >
                        <TerminalSquare className="h-3 w-3 text-violet-400" />
                        Open Chat
                      </button>
                    )}
                  </div>

                  {sortedInstalled.length === 0 ? (
                    <div className="p-6 text-center space-y-2">
                      <div className="mx-auto h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950/70 flex items-center justify-center text-zinc-400">
                        <HardDriveDownload className="h-4 w-4" />
                      </div>
                      <div className="text-xs font-medium text-zinc-200">
                        No GGUF models installed on this device
                      </div>
                      <p className="text-[11px] text-zinc-400 max-w-md mx-auto">
                        Pull from a paired LAN peer or download from the curated
                        catalog below, or import an existing local{" "}
                        <span className="font-mono">.gguf</span> file.
                      </p>
                    </div>
                  ) : (
                    sortedInstalled.map((m) => {
                      const isLoaded =
                        sup.state === "ready" &&
                        sup.loaded_model_id === m.model_id;
                      const fromLan =
                        m.source_url?.startsWith("symphony-lan://");
                      const isExpanded = Boolean(expandedModelIds[m.model_id]);
                      const isConfirmingDelete =
                        confirmDeleteModelId === m.model_id;
                      const isDeleting =
                        isModelBusy === `__delete__:${m.model_id}`;
                      const activeTokPerSec =
                        m.bench_tok_per_sec ?? sup.last_tok_per_sec;

                      return (
                        <div key={m.model_id}>
                          {isLoaded ? (
                            <div className="p-4 bg-emerald-500/[0.04] space-y-3">
                              <div className="flex items-center justify-between gap-2">
                                <span className="inline-flex items-center gap-1.5 text-[11px] font-mono font-medium text-emerald-300">
                                  <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse shrink-0" />
                                  LOADED
                                  {activeTokPerSec != null
                                    ? ` · ${activeTokPerSec.toFixed(1)} tok/s`
                                    : ""}
                                </span>

                                <button
                                  type="button"
                                  disabled={
                                    isModelBusy === "__unload__" || isDeleting
                                  }
                                  onClick={handleUnloadModel}
                                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-400/30 disabled:opacity-50 text-emerald-200 text-xs font-medium transition shrink-0"
                                >
                                  <CheckCircle2 className="h-3.5 w-3.5" />
                                  Unload
                                </button>
                              </div>

                              <div className="flex items-start gap-3 min-w-0">
                                <div className="hidden sm:flex h-8 w-8 rounded-xl border border-emerald-500/35 bg-emerald-500/10 text-emerald-300 items-center justify-center shrink-0 mt-0.5">
                                  <Cpu className="h-4 w-4" />
                                </div>

                                <div className="min-w-0 flex-1 space-y-1.5">
                                  <div className="text-sm font-semibold leading-snug text-zinc-100 break-words">
                                    {m.display_name}
                                  </div>
                                  <div className="flex flex-wrap items-center gap-1.5 text-[11px] font-mono text-zinc-400">
                                    <span className="px-1.5 py-0.5 rounded bg-zinc-800 text-[10px] text-zinc-300">
                                      {m.quantization}
                                    </span>
                                    <span>
                                      {m.param_billions}B ·{" "}
                                      {formatBytes(m.size_bytes)} ·{" "}
                                      {Math.round(m.recommended_context / 1024)}
                                      k ctx
                                    </span>
                                    {fromLan && (
                                      <span className="px-1.5 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[10px] font-sans font-medium">
                                        LAN Cached
                                      </span>
                                    )}
                                  </div>
                                </div>
                              </div>

                              <div className="flex items-center justify-between gap-2 pt-2 border-t border-zinc-800/70">
                                <button
                                  type="button"
                                  disabled={isDeleting}
                                  onClick={() =>
                                    setConfirmDeleteModelId(
                                      isConfirmingDelete ? null : m.model_id,
                                    )
                                  }
                                  className={`inline-flex items-center gap-1 px-2 py-1 -ml-2 rounded-lg text-xs transition disabled:opacity-50 ${
                                    isConfirmingDelete
                                      ? "bg-rose-500/15 text-rose-300 border border-rose-500/35"
                                      : "text-zinc-400 hover:text-rose-300 hover:bg-rose-500/10"
                                  }`}
                                  title="Remove installed model"
                                >
                                  <Trash2 className="h-3.5 w-3.5" />
                                  Remove
                                </button>

                                <button
                                  type="button"
                                  onClick={() =>
                                    toggleModelExpanded(m.model_id)
                                  }
                                  className="inline-flex items-center gap-1 px-2 py-1 -mr-2 rounded-lg text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                                >
                                  {isExpanded
                                    ? "Hide details"
                                    : "Model details"}
                                  {isExpanded ? (
                                    <ChevronDown className="h-3.5 w-3.5" />
                                  ) : (
                                    <ChevronRight className="h-3.5 w-3.5" />
                                  )}
                                </button>
                              </div>
                            </div>
                          ) : (
                            <div className="p-4 flex items-center justify-between gap-3">
                              <div className="flex items-start gap-3 min-w-0 flex-1">
                                <div className="hidden sm:flex h-8 w-8 rounded-xl border border-zinc-800 bg-zinc-950/70 text-zinc-400 items-center justify-center shrink-0 mt-0.5">
                                  <Cpu className="h-4 w-4" />
                                </div>

                                <div className="min-w-0 flex-1 space-y-1">
                                  <div className="flex flex-wrap items-center gap-1.5">
                                    <span className="text-xs font-semibold leading-snug text-zinc-100 break-words">
                                      {m.display_name}
                                    </span>
                                    <span className="hidden sm:inline-block px-1.5 py-0.5 rounded bg-zinc-800 text-[10px] font-mono text-zinc-300">
                                      {m.quantization}
                                    </span>
                                    {fromLan && (
                                      <span className="px-1.5 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[10px] font-medium">
                                        LAN Cached
                                      </span>
                                    )}
                                  </div>
                                  <div className="text-[11px] text-zinc-400 font-mono">
                                    <span className="sm:hidden">
                                      {m.quantization} ·{" "}
                                    </span>
                                    {m.param_billions}B ·{" "}
                                    {formatBytes(m.size_bytes)} ·{" "}
                                    {Math.round(m.recommended_context / 1024)}k
                                    ctx
                                    {m.bench_tok_per_sec
                                      ? ` · ${m.bench_tok_per_sec.toFixed(1)} tok/s`
                                      : ""}
                                  </div>
                                </div>
                              </div>

                              <div className="flex items-center gap-1.5 sm:gap-2 shrink-0">
                                <button
                                  type="button"
                                  disabled={
                                    isModelBusy === m.model_id || isDeleting
                                  }
                                  onClick={() => handleLoadModel(m.model_id)}
                                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                                >
                                  {isModelBusy === m.model_id ? (
                                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                  ) : (
                                    <Play className="h-3.5 w-3.5" />
                                  )}
                                  Load
                                </button>

                                <button
                                  type="button"
                                  disabled={isDeleting}
                                  onClick={() =>
                                    setConfirmDeleteModelId(
                                      isConfirmingDelete ? null : m.model_id,
                                    )
                                  }
                                  className={`inline-flex items-center gap-1 p-1.5 sm:px-2 sm:py-1 rounded-lg text-xs transition disabled:opacity-50 ${
                                    isConfirmingDelete
                                      ? "bg-rose-500/15 text-rose-300 border border-rose-500/35"
                                      : "text-zinc-400 hover:text-rose-300 hover:bg-rose-500/10"
                                  }`}
                                  title="Remove installed model"
                                  aria-label="Remove installed model"
                                >
                                  <Trash2 className="h-3.5 w-3.5" />
                                  <span className="hidden sm:inline">
                                    Remove
                                  </span>
                                </button>

                                <button
                                  type="button"
                                  onClick={() =>
                                    toggleModelExpanded(m.model_id)
                                  }
                                  className="inline-flex items-center gap-1 p-1.5 sm:px-2 sm:py-1 rounded-lg text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                                  title={
                                    isExpanded
                                      ? "Hide model details"
                                      : "Show model details"
                                  }
                                  aria-label={
                                    isExpanded
                                      ? "Hide model details"
                                      : "Show model details"
                                  }
                                >
                                  <span className="hidden sm:inline">
                                    {isExpanded ? "Hide" : "Details"}
                                  </span>
                                  {isExpanded ? (
                                    <ChevronDown className="h-3.5 w-3.5" />
                                  ) : (
                                    <ChevronRight className="h-3.5 w-3.5" />
                                  )}
                                </button>
                              </div>
                            </div>
                          )}

                          {isConfirmingDelete && (
                            <div className="px-4 py-2.5 border-t border-rose-500/25 bg-rose-950/20 flex flex-wrap items-center justify-between gap-2 text-xs">
                              <span className="text-rose-200">
                                Delete {formatBytes(m.size_bytes)} from disk?
                                {isLoaded
                                  ? " The model will be unloaded first."
                                  : ""}
                              </span>
                              <div className="flex items-center gap-1.5 shrink-0">
                                <button
                                  type="button"
                                  disabled={isDeleting}
                                  onClick={() => handleDeleteModel(m.model_id)}
                                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium transition"
                                >
                                  {isDeleting && (
                                    <Loader2 className="h-3 w-3 animate-spin" />
                                  )}
                                  Confirm Delete
                                </button>
                                <button
                                  type="button"
                                  disabled={isDeleting}
                                  onClick={() => setConfirmDeleteModelId(null)}
                                  className="px-2 py-1 rounded-lg border border-zinc-700 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs transition"
                                >
                                  Cancel
                                </button>
                              </div>
                            </div>
                          )}

                          {isExpanded && (
                            <div className="px-4 pb-4 pt-3 border-t border-zinc-800/60 bg-zinc-950/35 space-y-3 text-xs">
                              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                                <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                                  <span className="text-zinc-400 shrink-0">
                                    SHA-256
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      handleCopyDeviceField(
                                        `model_sha_${m.model_id}`,
                                        m.sha256,
                                      )
                                    }
                                    className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                                    title="Copy SHA-256"
                                  >
                                    <span className="truncate">
                                      {m.sha256}
                                    </span>
                                    {copiedDeviceField ===
                                    `model_sha_${m.model_id}` ? (
                                      <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                                    ) : (
                                      <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                                    )}
                                  </button>
                                </div>

                                <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                                  <span className="text-zinc-400 shrink-0">
                                    Source
                                  </span>
                                  <span className="font-mono text-zinc-300 truncate">
                                    {fromLan
                                      ? "LAN mTLS Peer Cache"
                                      : m.source_url
                                        ? "Remote Download"
                                        : "Local File Import"}
                                  </span>
                                </div>

                                <div className="sm:col-span-2 flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                                  <span className="text-zinc-400 shrink-0">
                                    File Path
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      handleCopyDeviceField(
                                        `model_path_${m.model_id}`,
                                        m.file_path,
                                      )
                                    }
                                    className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                                    title="Copy local GGUF path"
                                  >
                                    <span className="truncate">
                                      {m.file_path}
                                    </span>
                                    {copiedDeviceField ===
                                    `model_path_${m.model_id}` ? (
                                      <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                                    ) : (
                                      <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                                    )}
                                  </button>
                                </div>
                              </div>

                              <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-zinc-800/60">
                                <span className="text-[11px] text-zinc-500">
                                  Installed{" "}
                                  {new Date(m.installed_at).toLocaleDateString()}
                                </span>
                              </div>
                            </div>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>

                {/* 4. Curated GGUF Catalog (Grouped Quiet Card with Filter Chips) */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                  <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="text-xs font-semibold text-zinc-200">
                        Curated Catalog
                      </span>
                      <span className="text-[11px] font-mono text-zinc-400">
                        {filteredCatalog.length} models
                        {lanAvailableCount > 0
                          ? ` · ${lanAvailableCount} on LAN`
                          : ""}
                      </span>
                    </div>

                    <div className="inline-flex rounded-xl border border-zinc-800 bg-zinc-950 p-1 gap-1">
                      {(
                        [
                          { id: "all", label: "All" },
                          { id: "fits", label: "Fits Device" },
                          ...(lanAvailableCount > 0
                            ? [{ id: "lan", label: "On LAN" }]
                            : []),
                        ] as Array<{
                          id: "all" | "fits" | "lan";
                          label: string;
                        }>
                      ).map((opt) => {
                        const active = effectiveFilter === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            onClick={() => setCatalogFilter(opt.id)}
                            className={`px-2.5 py-1 rounded-lg text-xs transition ${
                              active
                                ? "bg-violet-500/25 text-violet-200 border border-violet-400/35 font-semibold"
                                : "text-zinc-400 hover:text-zinc-200 border border-transparent"
                            }`}
                          >
                            {opt.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  {filteredCatalog.length === 0 ? (
                    <div className="p-5 text-center text-xs text-zinc-400">
                      No catalog models match this filter.
                    </div>
                  ) : (
                    filteredCatalog.map(
                      ({ entry, fit_badge, is_installed, lan_peers }) => {
                        const hasLanPeer = lan_peers && lan_peers.length > 0;
                        const isDownloading = activeDownloadIds.has(
                          entry.model_id,
                        );

                        return (
                          <div
                            key={entry.model_id}
                            className={`p-4 flex flex-wrap items-center justify-between gap-3 ${
                              hasLanPeer && !is_installed
                                ? "bg-emerald-950/10"
                                : ""
                            }`}
                          >
                            <div className="min-w-0 flex-1 space-y-1">
                              <div className="flex flex-wrap items-center gap-1.5">
                                <span className="text-xs font-semibold text-zinc-100">
                                  {entry.display_name}
                                </span>
                                <FitBadgePill badge={fit_badge} />
                                {hasLanPeer && !is_installed && (
                                  <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-emerald-500/15 border border-emerald-400/25 text-[10px] text-emerald-300 font-medium">
                                    <Wifi className="h-3 w-3" />
                                    LAN: {lan_peers.join(", ")}
                                  </span>
                                )}
                              </div>
                              <div className="text-[11px] text-zinc-400 font-mono truncate">
                                {entry.param_billions}B · {entry.quantization} ·{" "}
                                {formatBytes(entry.size_bytes)} ·{" "}
                                {Math.round(entry.recommended_context / 1024)}k
                                ctx · SHA {entry.sha256.slice(0, 10)}…
                              </div>
                            </div>

                            <div className="shrink-0">
                              {is_installed ? (
                                <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-emerald-500/10 text-xs text-emerald-300 font-medium">
                                  <CheckCircle2 className="h-3.5 w-3.5" />
                                  Installed
                                </span>
                              ) : isDownloading ? (
                                <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-500/15 text-violet-200 text-xs font-medium">
                                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                  Downloading
                                </span>
                              ) : hasLanPeer ? (
                                <button
                                  type="button"
                                  onClick={() =>
                                    handleCatalogDownload(entry.model_id)
                                  }
                                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-medium transition"
                                >
                                  <Wifi className="h-3.5 w-3.5" />
                                  Pull from LAN
                                </button>
                              ) : (
                                <button
                                  type="button"
                                  onClick={() =>
                                    handleCatalogDownload(entry.model_id)
                                  }
                                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-violet-600 text-zinc-100 text-xs font-medium transition"
                                >
                                  <Download className="h-3.5 w-3.5" />
                                  Download
                                </button>
                              )}
                            </div>
                          </div>
                        );
                      },
                    )
                  )}
                </div>

                {/* 5. Unified Custom URL & Local File Import Card */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                  {/* Collapsible Custom Hugging Face GGUF URL */}
                  <div>
                    <button
                      type="button"
                      onClick={() => setCustomUrlOpen((prev) => !prev)}
                      className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
                    >
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-zinc-100">
                          Download Custom Hugging Face GGUF
                        </div>
                        <div className="text-[11px] text-zinc-400 truncate mt-0.5">
                          Paste any .gguf link · Automatically checks paired LAN
                          peers by SHA-256 first
                        </div>
                      </div>
                      <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
                        {customUrlOpen ? "Hide" : "Add URL"}
                        {customUrlOpen ? (
                          <ChevronDown className="h-3.5 w-3.5" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" />
                        )}
                      </span>
                    </button>

                    {customUrlOpen && (
                      <form
                        onSubmit={handleCustomDownload}
                        className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-2.5"
                      >
                        <input
                          type="url"
                          required
                          value={customUrl}
                          onChange={(e) => setCustomUrl(e.target.value)}
                          placeholder="https://huggingface.co/.../resolve/main/model.gguf"
                          className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100"
                        />
                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                          <input
                            type="text"
                            value={customName}
                            onChange={(e) => setCustomName(e.target.value)}
                            placeholder="Display Name (optional)"
                            className="rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100"
                          />
                          <input
                            type="text"
                            value={customSha256}
                            onChange={(e) => setCustomSha256(e.target.value)}
                            placeholder="Expected SHA-256 (auto if blank)"
                            className="rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100"
                          />
                        </div>
                        <button
                          type="submit"
                          disabled={isModelBusy === "__custom_dl__"}
                          className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                        >
                          {isModelBusy === "__custom_dl__" ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          ) : (
                            <Download className="h-3.5 w-3.5" />
                          )}
                          Verify &amp; Download Custom GGUF
                        </button>
                      </form>
                    )}
                  </div>

                  {/* Collapsible Import Local GGUF File */}
                  <div>
                    <button
                      type="button"
                      onClick={() => setImportLocalOpen((prev) => !prev)}
                      className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
                    >
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-zinc-100">
                          Import Local GGUF File
                        </div>
                        <div className="text-[11px] text-zinc-400 truncate mt-0.5">
                          Register an existing .gguf file on disk and share its
                          SHA-256 with your LAN mesh
                        </div>
                      </div>
                      <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
                        {importLocalOpen ? "Hide" : "Import"}
                        {importLocalOpen ? (
                          <ChevronDown className="h-3.5 w-3.5" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" />
                        )}
                      </span>
                    </button>

                    {importLocalOpen && (
                      <form
                        onSubmit={handleImportLocal}
                        className="px-4 pb-4 pt-3 border-t border-zinc-800/80 flex flex-wrap sm:flex-nowrap gap-2"
                      >
                        <input
                          type="text"
                          required
                          value={localGgufPath}
                          onChange={(e) => setLocalGgufPath(e.target.value)}
                          placeholder="/Users/you/Models/qwen2.5-coder-7b-q4_k_m.gguf"
                          className="flex-1 min-w-0 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100"
                        />
                        <button
                          type="submit"
                          disabled={isModelBusy === "__import__"}
                          className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium transition shrink-0"
                        >
                          {isModelBusy === "__import__" ? (
                            <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          ) : (
                            <FolderOpen className="h-3.5 w-3.5" />
                          )}
                          Hash &amp; Register
                        </button>
                      </form>
                    )}
                  </div>
                </div>
              </section>
            );
          })()}

        {/* 3. NETWORK VIEW (B3 · Quiet Card Stack) */}
        {section === "network" &&
          (() => {
            const localNode = fleet.local_node;
            const pairedPeers = fleet.paired_peers;
            const onlinePeers = pairedPeers.filter((p) => p.online);
            const discoveredUnpaired = fleet.discovered_unpaired;
            const staticPeers = localNode.static_peers;

            const sortedPeers = [...pairedPeers].sort((a, b) => {
              if (a.online !== b.online) return a.online ? -1 : 1;
              const aCond = electedConductor?.node_id === a.node_id ? 1 : 0;
              const bCond = electedConductor?.node_id === b.node_id ? 1 : 0;
              if (aCond !== bCond) return bCond - aCond;
              return a.display_name.localeCompare(b.display_name);
            });

            const onlineFreeMemMb =
              localNode.manifest.compute.free_mem_mb +
              onlinePeers.reduce(
                (acc, p) => acc + (p.manifest?.compute.free_mem_mb ?? 0),
                0,
              );
            const totalCachedBlobs =
              localNode.cached_models.length +
              pairedPeers.reduce((acc, p) => acc + p.cached_models.length, 0);

            const meshHeadline =
              pairedPeers.length === 0
                ? "Standalone mode — pair a device to form a mesh"
                : onlinePeers.length === pairedPeers.length
                  ? `All ${pairedPeers.length} mesh device${pairedPeers.length === 1 ? "" : "s"} online`
                  : onlinePeers.length > 0
                    ? `${onlinePeers.length} of ${pairedPeers.length} mesh devices online`
                    : `${pairedPeers.length} paired device${pairedPeers.length === 1 ? "" : "s"} · currently offline`;

            const meshPillClass =
              onlinePeers.length > 0
                ? "bg-emerald-500/15 border-emerald-400/35 text-emerald-200"
                : pairedPeers.length > 0
                  ? "bg-amber-500/15 border-amber-400/35 text-amber-200"
                  : "bg-violet-500/15 border-violet-400/35 text-violet-200";

            const meshPillLabel =
              onlinePeers.length > 0
                ? "MESH ACTIVE"
                : pairedPeers.length > 0
                  ? "PEERS OFFLINE"
                  : "LISTENING";

            const pairingRemainingSecs = pairing
              ? Math.max(
                  0,
                  Math.ceil(
                    (new Date(pairing.expires_at).getTime() - pairingNowMs) /
                      1000,
                  ),
                )
              : 0;
            const pairingExpired = pairing != null && pairingRemainingSecs <= 0;

            const formatCountdown = (secs: number) => {
              const m = Math.floor(secs / 60);
              const s = secs % 60;
              return m > 0
                ? `${m}m ${String(s).padStart(2, "0")}s`
                : `${s}s`;
            };

            const formatPinDisplay = (pin: string) =>
              pin.length === 6 ? `${pin.slice(0, 3)} ${pin.slice(3)}` : pin;

            const friendlyLifecycle = (state: string) => {
              switch (state) {
                case "COMPUTING":
                  return "Computing";
                case "MODEL_WARM":
                  return "Warm";
                case "IDLE_ELIGIBLE":
                  return "Idle Ready";
                case "YIELDING":
                  return "Stopping";
                default:
                  return "Active User";
              }
            };

            const openPairingTab = (tab: PairingWizardTab) => {
              if (pairingPanelOpen && wizardTab === tab) {
                setPairingPanelOpen(false);
              } else {
                setWizardTab(tab);
                setPairingPanelOpen(true);
              }
            };

            const togglePeerExpanded = (nodeId: string) => {
              setExpandedPeerIds((prev) => ({
                ...prev,
                [nodeId]: !prev[nodeId],
              }));
              setConfirmRevokeNodeId((prev) => (prev === nodeId ? null : prev));
            };

            return (
              <section className="mt-6 space-y-4 max-w-3xl">
                {/* 1. Calm Mesh Hero & Pairing Controls */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="space-y-1 min-w-0">
                      <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
                        <span className="font-medium text-zinc-300">
                          Local Compute Mesh
                        </span>
                        <span>·</span>
                        <span className="font-mono">
                          mTLS 1.3 · :{localNode.mesh_port}
                        </span>
                        {localNode.is_ca_issuer && (
                          <span className="px-1.5 py-0.5 rounded-md bg-emerald-500/15 text-emerald-300 text-[11px] font-medium">
                            Root CA
                          </span>
                        )}
                      </div>
                      <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
                        {meshHeadline}
                      </h3>
                      <p className="text-xs text-zinc-400">
                        Conductor:{" "}
                        <span className="font-mono text-zinc-200">
                          {electedConductor
                            ? `${electedConductor.display_name}${electedConductor.loaded_model ? ` · ${electedConductor.loaded_model}` : ""}`
                            : "Awaiting Model"}
                        </span>{" "}
                        · {(onlineFreeMemMb / 1024).toFixed(1)} GB mesh free ·{" "}
                        {totalCachedBlobs} cached GGUF(s)
                      </p>
                    </div>

                    <div className="flex flex-wrap items-center gap-2 shrink-0">
                      <span
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[11px] font-mono font-medium ${meshPillClass}`}
                      >
                        {onlinePeers.length > 0 && (
                          <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse" />
                        )}
                        {meshPillLabel}
                      </span>

                      <button
                        type="button"
                        disabled={isMeshBusy}
                        onClick={handleSyncFleet}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
                        title="Probe peers over mTLS 1.3 and refresh LAN discovery"
                      >
                        <RefreshCw
                          className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
                        />
                        Refresh
                      </button>
                    </div>
                  </div>

                  {/* 2 Calm Pairing Action Cards */}
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                    <button
                      type="button"
                      onClick={() => openPairingTab("host")}
                      className={`rounded-xl border p-3 text-left transition ${
                        pairingPanelOpen && wizardTab === "host"
                          ? "border-violet-400/50 bg-violet-500/10"
                          : "border-zinc-800 bg-zinc-950/50 hover:bg-zinc-950/90 hover:border-zinc-700"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span
                          className={`inline-flex items-center gap-1.5 text-xs font-semibold ${
                            pairingPanelOpen && wizardTab === "host"
                              ? "text-violet-200"
                              : "text-zinc-200"
                          }`}
                        >
                          <QrCode className="h-3.5 w-3.5 text-violet-400" />
                          Add Device (QR / PIN)
                        </span>
                        <span
                          className={`h-2.5 w-2.5 rounded-full border ${
                            pairingPanelOpen && wizardTab === "host"
                              ? "border-violet-400 bg-violet-400"
                              : "border-zinc-600 bg-transparent"
                          }`}
                        />
                      </div>
                      <div className="text-[11px] text-zinc-400 mt-0.5">
                        Show a 2-minute enrollment QR code &amp; 6-digit PIN
                      </div>
                    </button>

                    <button
                      type="button"
                      onClick={() => openPairingTab("join")}
                      className={`rounded-xl border p-3 text-left transition ${
                        pairingPanelOpen && wizardTab === "join"
                          ? "border-violet-400/50 bg-violet-500/10"
                          : "border-zinc-800 bg-zinc-950/50 hover:bg-zinc-950/90 hover:border-zinc-700"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span
                          className={`inline-flex items-center gap-1.5 text-xs font-semibold ${
                            pairingPanelOpen && wizardTab === "join"
                              ? "text-violet-200"
                              : "text-zinc-200"
                          }`}
                        >
                          <KeyRound className="h-3.5 w-3.5 text-violet-400" />
                          Join Existing Mesh
                        </span>
                        <div className="flex items-center gap-1.5">
                          {discoveredUnpaired.length > 0 && (
                            <span className="px-1.5 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[10px] font-mono font-medium">
                              {discoveredUnpaired.length} nearby
                            </span>
                          )}
                          <span
                            className={`h-2.5 w-2.5 rounded-full border ${
                              pairingPanelOpen && wizardTab === "join"
                                ? "border-violet-400 bg-violet-400"
                                : "border-zinc-600 bg-transparent"
                            }`}
                          />
                        </div>
                      </div>
                      <div className="text-[11px] text-zinc-400 mt-0.5">
                        Connect using a host PIN, pairing URI, or LAN discovery
                      </div>
                    </button>
                  </div>

                  {/* Collapsible Nearby Unpaired Discovery Bar */}
                  {discoveredUnpaired.length > 0 && (
                    <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
                      <button
                        type="button"
                        onClick={() => setNetworkNearbyOpen((prev) => !prev)}
                        className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-zinc-900/50 transition"
                      >
                        <span className="inline-flex items-center gap-2 font-medium text-zinc-200 text-left">
                          <span className="h-2 w-2 rounded-full bg-violet-400 animate-pulse shrink-0" />
                          {discoveredUnpaired.length} unpaired Symphony device
                          {discoveredUnpaired.length > 1 ? "s" : ""} discovered
                          on LAN
                        </span>
                        <span className="inline-flex items-center gap-1 text-zinc-400 shrink-0">
                          {networkNearbyOpen ? "Hide" : "Inspect"}
                          {networkNearbyOpen ? (
                            <ChevronDown className="h-3.5 w-3.5" />
                          ) : (
                            <ChevronRight className="h-3.5 w-3.5" />
                          )}
                        </span>
                      </button>

                      {networkNearbyOpen && (
                        <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 grid grid-cols-1 sm:grid-cols-2 gap-2">
                          {discoveredUnpaired.map((d) => {
                            const addr = d.addresses[0] ?? "";
                            return (
                              <div
                                key={d.txt.node_id}
                                className="rounded-lg border border-zinc-800/80 bg-zinc-900/70 px-3 py-2 flex items-center justify-between gap-2 text-xs"
                              >
                                <div className="min-w-0">
                                  <div className="font-mono text-zinc-200 truncate">
                                    {d.txt.node_id}
                                  </div>
                                  <div className="font-mono text-[11px] text-zinc-400 truncate">
                                    {addr} · CA{" "}
                                    {d.txt.mesh_fingerprint.slice(0, 10)}…
                                  </div>
                                </div>
                                <button
                                  type="button"
                                  onClick={() => {
                                    setJoinEndpoint(addr);
                                    setJoinExpectedFp(d.txt.mesh_fingerprint);
                                    setWizardTab("join");
                                    setPairingPanelOpen(true);
                                  }}
                                  className="px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-[11px] font-medium shrink-0 transition"
                                >
                                  Pair
                                </button>
                              </div>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  )}
                </div>

                {/* 2. Collapsible Zero-Trust Pairing Panel */}
                {pairingPanelOpen && (
                  <div className="rounded-2xl border border-violet-500/30 bg-zinc-900/60 p-5 space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <h4 className="text-sm font-semibold text-zinc-100 flex items-center gap-2">
                          {wizardTab === "host" ? (
                            <QrCode className="h-4 w-4 text-violet-400" />
                          ) : (
                            <KeyRound className="h-4 w-4 text-violet-400" />
                          )}
                          {wizardTab === "host"
                            ? "Add Device to This Mesh"
                            : "Join an Existing Mesh"}
                        </h4>
                        <p className="text-[11px] text-zinc-400 mt-0.5">
                          Mutual TLS 1.3 + Ed25519 certificate exchange over
                          local Wi-Fi or Ethernet.
                        </p>
                      </div>
                      <button
                        type="button"
                        onClick={() => setPairingPanelOpen(false)}
                        className="px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-400 hover:text-zinc-200 transition"
                      >
                        Close
                      </button>
                    </div>

                    {wizardTab === "host" ? (
                      <div className="space-y-4">
                        <div className="flex flex-wrap items-center justify-between gap-3">
                          <button
                            type="button"
                            disabled={isMeshBusy}
                            onClick={handleGeneratePairing}
                            className="inline-flex items-center gap-2 px-3.5 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                          >
                            {isMeshBusy ? (
                              <Loader2 className="h-3.5 w-3.5 animate-spin" />
                            ) : (
                              <QrCode className="h-3.5 w-3.5" />
                            )}
                            {pairing
                              ? "Regenerate QR & 6-Digit PIN"
                              : "Generate 2-Min QR & 6-Digit PIN"}
                          </button>
                          <span className="text-[11px] text-zinc-400">
                            Single-use ticket bound to your Mesh Root CA
                          </span>
                        </div>

                        {pairing && (
                          <div className="rounded-xl border border-violet-500/25 bg-zinc-950/60 p-4 flex flex-col sm:flex-row items-center gap-5">
                            <div className="rounded-xl bg-white p-2 shrink-0 shadow-md">
                              <img
                                src={`data:image/svg+xml;utf8,${encodeURIComponent(pairing.qr_svg)}`}
                                alt="Symphony Pairing QR Code"
                                className="h-40 w-40"
                              />
                            </div>

                            <div className="space-y-3 min-w-0 flex-1 w-full">
                              <div className="flex flex-wrap items-start justify-between gap-2">
                                <div>
                                  <div className="text-[11px] uppercase tracking-wider text-violet-300 font-semibold">
                                    6-Digit Pairing PIN
                                  </div>
                                  <div className="flex items-center gap-2 mt-0.5">
                                    <span className="text-2xl font-mono font-bold tracking-widest text-zinc-50">
                                      {formatPinDisplay(pairing.pin_code)}
                                    </span>
                                    <button
                                      type="button"
                                      onClick={() =>
                                        handleCopyDeviceField(
                                          "pair_pin",
                                          pairing.pin_code,
                                        )
                                      }
                                      className="p-1.5 rounded-lg border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 transition"
                                      title="Copy 6-digit PIN"
                                    >
                                      {copiedDeviceField === "pair_pin" ? (
                                        <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />
                                      ) : (
                                        <Copy className="h-3.5 w-3.5" />
                                      )}
                                    </button>
                                  </div>
                                </div>

                                <span
                                  className={`px-2 py-0.5 rounded-full border text-[11px] font-mono ${
                                    pairingExpired
                                      ? "bg-rose-500/15 border-rose-400/35 text-rose-200"
                                      : "bg-emerald-500/15 border-emerald-400/35 text-emerald-200"
                                  }`}
                                >
                                  {pairingExpired
                                    ? "Expired"
                                    : `Expires in ${formatCountdown(pairingRemainingSecs)}`}
                                </span>
                              </div>

                              <div className="text-xs text-zinc-400 font-mono truncate">
                                Host:{" "}
                                <span className="text-zinc-200">
                                  {pairing.host_endpoint}
                                </span>
                              </div>

                              <div className="flex items-center gap-2">
                                <input
                                  type="text"
                                  readOnly
                                  value={pairing.qr_uri}
                                  className="flex-1 min-w-0 rounded-lg bg-zinc-900 border border-zinc-800 px-2.5 py-1.5 text-[11px] font-mono text-zinc-300"
                                />
                                <button
                                  type="button"
                                  onClick={() =>
                                    handleCopyDeviceField(
                                      "pair_uri",
                                      pairing.qr_uri,
                                    )
                                  }
                                  className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-xs text-zinc-200 transition shrink-0"
                                >
                                  {copiedDeviceField === "pair_uri" ? (
                                    <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />
                                  ) : (
                                    <Copy className="h-3.5 w-3.5" />
                                  )}
                                  {copiedDeviceField === "pair_uri"
                                    ? "Copied"
                                    : "Copy URI"}
                                </button>
                              </div>
                            </div>
                          </div>
                        )}
                      </div>
                    ) : (
                      <div className="space-y-4">
                        {discoveredUnpaired.length > 0 && (
                          <div className="space-y-1.5">
                            <div className="text-[11px] font-medium text-zinc-400">
                              Nearby LAN Nodes (click to pre-fill)
                            </div>
                            <div className="flex flex-wrap gap-2">
                              {discoveredUnpaired.map((d) => {
                                const addr = d.addresses[0] ?? "";
                                const selected =
                                  joinEndpoint === addr && addr !== "";
                                return (
                                  <button
                                    key={d.txt.node_id}
                                    type="button"
                                    onClick={() => {
                                      setJoinEndpoint(addr);
                                      setJoinExpectedFp(d.txt.mesh_fingerprint);
                                    }}
                                    className={`px-2.5 py-1.5 rounded-lg border text-xs font-mono transition ${
                                      selected
                                        ? "border-violet-400/50 bg-violet-500/15 text-violet-200"
                                        : "border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300"
                                    }`}
                                  >
                                    {d.txt.node_id} · {addr}
                                  </button>
                                );
                              })}
                            </div>
                          </div>
                        )}

                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                          <form
                            onSubmit={handleJoinByPin}
                            className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-4 space-y-2.5"
                          >
                            <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
                              <KeyRound className="h-3.5 w-3.5 text-violet-400" />
                              Host IP:Port + 6-Digit PIN
                            </div>
                            <input
                              type="text"
                              required
                              value={joinEndpoint}
                              onChange={(e) => setJoinEndpoint(e.target.value)}
                              placeholder="192.168.1.10:51740"
                              className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100"
                            />
                            <input
                              type="text"
                              required
                              maxLength={6}
                              value={joinPin}
                              onChange={(e) => setJoinPin(e.target.value)}
                              placeholder="6-Digit PIN (e.g. 482910)"
                              className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-3 py-2 text-xs font-mono tracking-widest text-zinc-100"
                            />
                            {joinExpectedFp && (
                              <div className="flex items-center justify-between gap-2 text-[11px] font-mono text-violet-300 bg-violet-500/10 border border-violet-400/25 rounded-lg px-2.5 py-1">
                                <span className="truncate">
                                  Pinned CA {joinExpectedFp.slice(0, 12)}…
                                </span>
                                <button
                                  type="button"
                                  onClick={() => setJoinExpectedFp("")}
                                  className="text-zinc-400 hover:text-zinc-200"
                                  title="Clear pinned fingerprint"
                                >
                                  ×
                                </button>
                              </div>
                            )}
                            <button
                              type="submit"
                              disabled={isMeshBusy}
                              className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                            >
                              {isMeshBusy ? (
                                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                              ) : (
                                <ShieldCheck className="h-3.5 w-3.5" />
                              )}
                              Verify PIN &amp; Pair
                            </button>
                          </form>

                          <form
                            onSubmit={handleJoinByQrUri}
                            className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-4 space-y-2.5 flex flex-col justify-between"
                          >
                            <div className="space-y-2.5">
                              <div className="flex items-center gap-2 text-xs font-semibold text-zinc-200">
                                <Link2 className="h-3.5 w-3.5 text-emerald-400" />
                                Pairing URI
                              </div>
                              <textarea
                                rows={3}
                                required
                                value={joinQrUri}
                                onChange={(e) => setJoinQrUri(e.target.value)}
                                placeholder="Paste symphony://pair?fp=...&ep=...&pin=..."
                                className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100"
                              />
                            </div>
                            <button
                              type="submit"
                              disabled={isMeshBusy}
                              className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-50 text-white text-xs font-medium transition"
                            >
                              {isMeshBusy ? (
                                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                              ) : (
                                <QrCode className="h-3.5 w-3.5" />
                              )}
                              Join via URI
                            </button>
                          </form>
                        </div>
                      </div>
                    )}
                  </div>
                )}

                {/* 3. Paired Mesh Devices (Grouped Quiet Card) */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                  <div className="px-4 py-3 flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="text-xs font-semibold text-zinc-200">
                        Paired Devices
                      </span>
                      <span className="text-[11px] font-mono text-zinc-400">
                        {onlinePeers.length}/{pairedPeers.length} online
                      </span>
                    </div>
                    {!pairingPanelOpen && (
                      <button
                        type="button"
                        onClick={() => openPairingTab("host")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition"
                      >
                        <Plus className="h-3 w-3" />
                        Pair Device
                      </button>
                    )}
                  </div>

                  {sortedPeers.length === 0 ? (
                    <div className="p-6 text-center space-y-3">
                      <div className="mx-auto h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950/70 flex items-center justify-center text-zinc-400">
                        <Wifi className="h-4 w-4" />
                      </div>
                      <div className="space-y-1">
                        <div className="text-xs font-medium text-zinc-200">
                          No paired peer devices yet
                        </div>
                        <p className="text-[11px] text-zinc-400 max-w-md mx-auto">
                          Pair macOS, Linux (x86_64 / arm64), or Android devices
                          over local Wi-Fi or Ethernet to share idle inference
                          and cached GGUF models.
                        </p>
                      </div>
                      {!pairingPanelOpen && (
                        <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                          <button
                            type="button"
                            onClick={() => openPairingTab("host")}
                            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                          >
                            <QrCode className="h-3.5 w-3.5" />
                            Show QR / PIN
                          </button>
                          <button
                            type="button"
                            onClick={() => openPairingTab("join")}
                            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                          >
                            <KeyRound className="h-3.5 w-3.5" />
                            Join Existing Mesh
                          </button>
                        </div>
                      )}
                    </div>
                  ) : (
                    sortedPeers.map((peer) => {
                      const m = peer.manifest;
                      const isExpanded = Boolean(expandedPeerIds[peer.node_id]);
                      const isConductor =
                        electedConductor?.node_id === peer.node_id;
                      const isConfirmingRevoke =
                        confirmRevokeNodeId === peer.node_id;
                      const PeerIcon =
                        peer.platform === "android"
                          ? Smartphone
                          : peer.platform === "macos"
                            ? Laptop
                            : Server;

                      const summaryLine =
                        peer.online && m
                          ? `${
                              m.compute.loaded_model
                                ? `${m.compute.loaded_model}${m.compute.bench_tok_per_sec > 0 ? ` (${m.compute.bench_tok_per_sec.toFixed(1)} tok/s)` : ""}`
                                : "No model loaded"
                            } · ${(m.compute.free_mem_mb / 1024).toFixed(1)} GB free · ${
                              m.power.on_ac ? "AC" : `${m.power.battery_pct}%`
                            } · ${friendlyLifecycle(m.state)}`
                          : `Last seen ${new Date(peer.last_seen_at).toLocaleTimeString()} · ${peer.endpoint ?? "mDNS"}`;

                      return (
                        <div key={peer.node_id}>
                          <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                            <div className="flex items-start gap-3 min-w-0 flex-1">
                              <div
                                className={`h-8 w-8 rounded-xl border flex items-center justify-center shrink-0 mt-0.5 ${
                                  peer.online
                                    ? "border-emerald-500/30 bg-emerald-500/10 text-emerald-300"
                                    : "border-zinc-800 bg-zinc-950/70 text-zinc-500"
                                }`}
                              >
                                <PeerIcon className="h-4 w-4" />
                              </div>

                              <div className="min-w-0 flex-1">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="text-xs font-semibold text-zinc-100 truncate">
                                    {peer.display_name}
                                  </span>
                                  <span className="px-1.5 py-0.5 rounded bg-zinc-800 text-[10px] font-mono text-zinc-300">
                                    {peer.platform}
                                  </span>
                                  {isConductor && (
                                    <span className="px-1.5 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[10px] font-medium">
                                      Conductor
                                    </span>
                                  )}
                                  {peer.is_ca_issuer && (
                                    <span className="px-1.5 py-0.5 rounded-md bg-emerald-500/15 text-emerald-300 text-[10px] font-medium">
                                      Root CA
                                    </span>
                                  )}
                                </div>
                                <div className="text-[11px] text-zinc-400 truncate mt-0.5">
                                  {summaryLine}
                                </div>
                              </div>
                            </div>

                            <div className="flex flex-wrap items-center gap-2 shrink-0">
                              <span
                                className={`inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[11px] font-mono ${
                                  peer.online
                                    ? "bg-emerald-500/15 text-emerald-300"
                                    : "bg-zinc-800 text-zinc-400"
                                }`}
                              >
                                <span
                                  className={`h-1.5 w-1.5 rounded-full ${
                                    peer.online
                                      ? "bg-emerald-400"
                                      : "bg-zinc-500"
                                  }`}
                                />
                                {peer.online
                                  ? peer.latency_ms != null
                                    ? `${peer.latency_ms}ms`
                                    : "Online"
                                  : "Offline"}
                              </span>

                              {peer.online && m?.compute.share_enabled && (
                                <button
                                  type="button"
                                  onClick={() => {
                                    setTargetNodeId(peer.node_id);
                                    setSection("orchestrate");
                                  }}
                                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                                >
                                  <TerminalSquare className="h-3.5 w-3.5" />
                                  Route Chat
                                </button>
                              )}

                              <button
                                type="button"
                                onClick={() => togglePeerExpanded(peer.node_id)}
                                className="inline-flex items-center gap-1 px-2 py-1 rounded-lg text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 transition"
                              >
                                {isExpanded ? "Hide" : "Details"}
                                {isExpanded ? (
                                  <ChevronDown className="h-3.5 w-3.5" />
                                ) : (
                                  <ChevronRight className="h-3.5 w-3.5" />
                                )}
                              </button>
                            </div>
                          </div>

                          {isExpanded && (
                            <div className="px-4 pb-4 pt-3 border-t border-zinc-800/60 bg-zinc-950/35 space-y-3 text-xs">
                              {m && (
                                <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                                  <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                                    <div className="text-[11px] text-zinc-400">
                                      Lifecycle
                                    </div>
                                    <div
                                      className={`text-xs font-mono font-medium mt-0.5 truncate ${
                                        m.compute.share_enabled
                                          ? "text-emerald-300"
                                          : "text-zinc-300"
                                      }`}
                                    >
                                      {m.state} ·{" "}
                                      {m.compute.share_enabled
                                        ? "Sharing"
                                        : "Paused"}
                                    </div>
                                  </div>
                                  <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                                    <div className="text-[11px] text-zinc-400">
                                      Power &amp; Thermal
                                    </div>
                                    <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                                      {m.power.on_ac
                                        ? "AC"
                                        : `${m.power.battery_pct}%`}{" "}
                                      ·{" "}
                                      {m.power.silicon_temp_c != null ||
                                      m.power.gpu_temp_c != null
                                        ? [
                                            m.power.silicon_temp_c != null
                                              ? `CPU ${Math.round(m.power.silicon_temp_c)}°C`
                                              : null,
                                            m.power.gpu_temp_c != null
                                              ? `GPU ${Math.round(m.power.gpu_temp_c)}°C`
                                              : null,
                                          ]
                                            .filter(Boolean)
                                            .join(" / ")
                                        : m.power.battery_temp_c != null
                                          ? `${m.power.battery_temp_c.toFixed(1)}°C`
                                          : m.power.thermal}
                                    </div>
                                  </div>
                                  <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                                    <div className="text-[11px] text-zinc-400">
                                      Memory &amp; Arch
                                    </div>
                                    <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                                      {(m.compute.free_mem_mb / 1024).toFixed(1)}{" "}
                                      GB · {m.os}/{m.arch}
                                    </div>
                                  </div>
                                  <div className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2">
                                    <div className="text-[11px] text-zinc-400">
                                      LAN Model Cache
                                    </div>
                                    <div className="text-xs font-mono font-medium text-zinc-200 mt-0.5 truncate">
                                      {peer.cached_models.length} GGUF blob(s)
                                    </div>
                                  </div>
                                </div>
                              )}

                              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                                <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                                  <span className="text-zinc-400 shrink-0">
                                    Node ID
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      handleCopyDeviceField(
                                        `peer_node_${peer.node_id}`,
                                        peer.node_id,
                                      )
                                    }
                                    className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                                    title="Copy Node ID"
                                  >
                                    <span className="truncate">
                                      {peer.node_id}
                                    </span>
                                    {copiedDeviceField ===
                                    `peer_node_${peer.node_id}` ? (
                                      <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                                    ) : (
                                      <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                                    )}
                                  </button>
                                </div>

                                <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                                  <span className="text-zinc-400 shrink-0">
                                    Endpoint
                                  </span>
                                  {peer.endpoint ? (
                                    <button
                                      type="button"
                                      onClick={() =>
                                        handleCopyDeviceField(
                                          `peer_ep_${peer.node_id}`,
                                          peer.endpoint!,
                                        )
                                      }
                                      className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                                      title="Copy Endpoint"
                                    >
                                      <span className="truncate">
                                        {peer.endpoint}
                                      </span>
                                      {copiedDeviceField ===
                                      `peer_ep_${peer.node_id}` ? (
                                        <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                                      ) : (
                                        <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                                      )}
                                    </button>
                                  ) : (
                                    <span className="font-mono text-zinc-300">
                                      mDNS
                                    </span>
                                  )}
                                </div>

                                <div className="sm:col-span-2 flex items-center justify-between gap-2 rounded-lg bg-zinc-950/70 border border-zinc-800/80 px-3 py-2">
                                  <span className="text-zinc-400 shrink-0">
                                    Cert SHA-256
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      handleCopyDeviceField(
                                        `peer_cert_${peer.node_id}`,
                                        peer.cert_sha256,
                                      )
                                    }
                                    className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                                    title="Copy Certificate SHA-256"
                                  >
                                    <span className="truncate">
                                      {peer.cert_sha256}
                                    </span>
                                    {copiedDeviceField ===
                                    `peer_cert_${peer.node_id}` ? (
                                      <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                                    ) : (
                                      <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                                    )}
                                  </button>
                                </div>
                              </div>

                              {peer.cached_models.length > 0 && (
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="text-[11px] text-zinc-400 mr-1">
                                    Cached Models:
                                  </span>
                                  {peer.cached_models.map((blob) => (
                                    <span
                                      key={blob.sha256}
                                      className="px-2 py-0.5 rounded-md bg-zinc-900 border border-zinc-800 text-[11px] font-mono text-zinc-300"
                                    >
                                      {blob.display_name} ({blob.quantization})
                                    </span>
                                  ))}
                                </div>
                              )}

                              <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-zinc-800/60">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  {m?.capabilities.map((cap) => (
                                    <span
                                      key={cap}
                                      className="px-2 py-0.5 rounded-md bg-zinc-900 border border-zinc-800 text-[10px] font-mono text-zinc-400"
                                    >
                                      {cap}
                                    </span>
                                  ))}
                                </div>

                                {isConfirmingRevoke ? (
                                  <div className="flex items-center gap-1.5">
                                    <span className="text-[11px] text-rose-300">
                                      Revoke mTLS cert?
                                    </span>
                                    <button
                                      type="button"
                                      onClick={() =>
                                        handleRemovePeer(
                                          peer.node_id,
                                          peer.display_name,
                                        )
                                      }
                                      className="px-2.5 py-1 rounded-lg bg-rose-600 hover:bg-rose-500 text-white text-xs font-medium transition"
                                    >
                                      Confirm Revoke
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() =>
                                        setConfirmRevokeNodeId(null)
                                      }
                                      className="px-2 py-1 rounded-lg border border-zinc-700 hover:bg-zinc-800 text-zinc-300 text-xs transition"
                                    >
                                      Cancel
                                    </button>
                                  </div>
                                ) : (
                                  <button
                                    type="button"
                                    onClick={() =>
                                      setConfirmRevokeNodeId(peer.node_id)
                                    }
                                    className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-zinc-400 hover:text-rose-300 hover:bg-zinc-800 transition"
                                  >
                                    <Trash2 className="h-3.5 w-3.5" />
                                    Unpair &amp; Revoke
                                  </button>
                                )}
                              </div>
                            </div>
                          )}
                        </div>
                      );
                    })
                  )}
                </div>

                {/* 4. Unified Discovery & Static Endpoints Card */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                  {/* Local Mesh Transport Summary Row */}
                  <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                    <div className="space-y-0.5 min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <Wifi className="h-3.5 w-3.5 text-violet-400" />
                        <span className="text-xs font-medium text-zinc-100">
                          Local Mesh Transport
                        </span>
                        <span className="px-2 py-0.5 rounded-full bg-violet-500/15 text-violet-300 text-[11px] font-mono">
                          _symphony._tcp.local
                        </span>
                      </div>
                      <div className="text-[11px] text-zinc-400 font-mono truncate">
                        {localNode.primary_lan_endpoint} · CA{" "}
                        {localNode.mesh_fingerprint.slice(0, 14)}…
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        type="button"
                        onClick={() =>
                          handleCopyDeviceField(
                            "net_lan",
                            localNode.primary_lan_endpoint,
                          )
                        }
                        className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-200 text-xs font-medium transition"
                      >
                        {copiedDeviceField === "net_lan" ? (
                          <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400" />
                        ) : (
                          <Copy className="h-3.5 w-3.5" />
                        )}
                        {copiedDeviceField === "net_lan"
                          ? "Copied"
                          : "Copy Endpoint"}
                      </button>
                      <button
                        type="button"
                        onClick={() => setSection("sharing")}
                        className="px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs transition"
                      >
                        Sharing Settings
                      </button>
                    </div>
                  </div>

                  {/* Collapsible Static Peer Endpoints Fallback */}
                  <div>
                    <button
                      type="button"
                      onClick={() =>
                        setNetworkStaticPeersOpen((prev) => !prev)
                      }
                      className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
                    >
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-zinc-100">
                          Static Peer Endpoints
                        </div>
                        <div className="text-[11px] text-zinc-400 truncate mt-0.5">
                          {staticPeers.length > 0
                            ? `${staticPeers.length} configured · Probed over mTLS 1.3 alongside mDNS`
                            : "Optional VLAN / Tailscale / AP isolation fallback when mDNS is blocked"}
                        </div>
                      </div>
                      <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
                        {networkStaticPeersOpen ? "Hide" : "Configure"}
                        {networkStaticPeersOpen ? (
                          <ChevronDown className="h-3.5 w-3.5" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" />
                        )}
                      </span>
                    </button>

                    {networkStaticPeersOpen && (
                      <div className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-3">
                        <form
                          onSubmit={handleAddStaticPeer}
                          className="flex flex-wrap sm:flex-nowrap gap-2"
                        >
                          <input
                            type="text"
                            value={staticPeerInput}
                            onChange={(e) => setStaticPeerInput(e.target.value)}
                            placeholder="e.g. 192.168.1.42:51740 or 100.64.0.8:51740"
                            className="flex-1 min-w-0 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100"
                          />
                          <button
                            type="submit"
                            disabled={isMeshBusy || !staticPeerInput.trim()}
                            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium transition shrink-0"
                          >
                            <Plus className="h-3.5 w-3.5" />
                            Add Endpoint
                          </button>
                        </form>

                        {staticPeers.length > 0 && (
                          <div className="flex flex-wrap gap-2">
                            {staticPeers.map((ep) => (
                              <span
                                key={ep}
                                className="inline-flex items-center gap-2 px-2.5 py-1 rounded-lg bg-zinc-950 border border-zinc-800 text-xs font-mono text-zinc-300"
                              >
                                {ep}
                                <button
                                  type="button"
                                  onClick={() => handleRemoveStaticPeer(ep)}
                                  className="text-zinc-500 hover:text-rose-400"
                                  title="Remove static endpoint"
                                >
                                  ×
                                </button>
                              </span>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                </div>
              </section>
            );
          })()}

        {/* 4. SHARING VIEW (Sectioned Cards Grid) */}
        {section === "sharing" && (
          <SharingView
            status={status}
            fleet={fleet}
            electedConductor={electedConductor}
            isAndroidHost={isAndroidHost}
            isServiceBusy={isServiceBusy}
            nodeDisplayLookup={nodeDisplayLookup}
            copiedDeviceField={copiedDeviceField}
            onCopyDeviceField={handleCopyDeviceField}
            onPatchIdlePolicy={handlePatchIdlePolicy}
            onTriggerFastYield={handleTriggerFastYield}
            onToggleAutostart={handleToggleAutostart}
            onToggleAndroidFgs={handleToggleAndroidFgs}
            onRequestDozeExemption={handleRequestDozeExemption}
          />
        )}

        {/* 6. SETTINGS VIEW */}
        {section === "settings" && (
          <SettingsView
            themePreference={themePreference}
            resolvedTheme={resolvedTheme}
            onChangeTheme={setThemePreference}
            status={status}
          />
        )}
      </main>

      {/* Mobile Bottom Tab Navigation Bar (Android / Narrow Viewports) */}
      <nav className="md:hidden fixed bottom-0 inset-x-0 z-40 border-t border-zinc-800/90 bg-zinc-950/95 backdrop-blur px-2 pt-1.5 safe-bottom grid grid-cols-5 gap-1">
        <MobileTabButton
          active={section === "orchestrate"}
          onClick={() => setSection("orchestrate")}
          icon={<TerminalSquare className="h-4 w-4" />}
          label="Orchestrate"
        />
        <MobileTabButton
          active={section === "models"}
          onClick={() => setSection("models")}
          icon={<HardDriveDownload className="h-4 w-4" />}
          label="Models"
          badge={
            hasActiveDownloads
              ? "DL"
              : inventory.installed.length > 0
                ? String(inventory.installed.length)
                : undefined
          }
        />
        <MobileTabButton
          active={section === "skills"}
          onClick={() => setSection("skills")}
          icon={<Sparkles className="h-4 w-4" />}
          label="Intelligence"
        />
        <MobileTabButton
          active={section === "sharing"}
          onClick={() => setSection("sharing")}
          icon={<Share2 className="h-4 w-4" />}
          label="Sharing"
          badge={
            isServingRemoteCompute || sharingMode !== "off"
              ? sharingBadge
              : undefined
          }
        />
        <MobileTabButton
          active={section === "network"}
          onClick={() => setSection("network")}
          icon={<Cpu className="h-4 w-4" />}
          label="Network"
          badge={
            fleet.paired_peers.length > 0
              ? `${status.online_peers_count}/${fleet.paired_peers.length}`
              : undefined
          }
        />
      </nav>
    </div>
  );
}

function MobileTabButton({
  active,
  onClick,
  icon,
  label,
  badge,
}: {
  active: boolean;
  onClick: () => void;
  icon: React.ReactNode;
  label: string;
  badge?: string;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={`relative flex flex-col items-center justify-center gap-0.5 py-1.5 rounded-xl text-[11px] font-medium transition min-h-[48px] ${
        active
          ? "text-violet-200 bg-violet-500/15"
          : "text-zinc-400 hover:text-zinc-200"
      }`}
    >
      {icon}
      <span>{label}</span>
      {badge && (
        <span className="absolute top-1 right-2 px-1.5 py-0.2 rounded-full bg-emerald-500/25 border border-emerald-400/35 text-[9px] font-mono text-emerald-200">
          {badge}
        </span>
      )}
    </button>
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
}: {
  active: boolean;
  onClick: () => void;
  icon: React.ReactNode;
  label: string;
  badge?: string;
  collapsed?: boolean;
  badgePulse?: boolean;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      title={collapsed ? (badge ? `${label} (${badge})` : label) : undefined}
      aria-label={badge ? `${label} (${badge})` : label}
      className={`relative flex items-center rounded-lg text-sm font-medium transition ${
        collapsed
          ? "justify-center px-0 py-2.5 w-full"
          : "justify-between gap-2 px-3 py-2"
      } ${
        active
          ? "bg-violet-500/15 text-violet-200 border border-violet-400/25"
          : "text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/60 border border-transparent"
      }`}
    >
      {collapsed ? (
        <>
          {icon}
          {badge && (
            <span
              className={`pointer-events-none absolute -top-1 -right-1 px-1 py-0.5 rounded-full bg-violet-950/95 border border-violet-400/40 text-[9px] leading-none font-mono text-violet-200 shadow-sm ${
                badgePulse ? "animate-pulse" : ""
              }`}
            >
              {badge}
            </span>
          )}
        </>
      ) : (
        <>
          <span className="flex items-center gap-2.5 truncate">
            {icon}
            <span className="truncate">{label}</span>
          </span>
          {badge && (
            <span
              className={`px-1.5 py-0.5 rounded-md bg-violet-500/25 text-[10px] font-mono text-violet-200 ${
                badgePulse ? "animate-pulse" : ""
              }`}
            >
              {badge}
            </span>
          )}
        </>
      )}
    </button>
  );
}

function FitBadgePill({ badge }: { badge: HardwareFitBadge }) {
  if (badge === "fast") {
    return (
      <span className="px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-300 text-[11px] font-medium shrink-0">
        Fast
      </span>
    );
  }
  if (badge === "balanced") {
    return (
      <span className="px-2 py-0.5 rounded-full bg-amber-500/15 text-amber-300 text-[11px] font-medium shrink-0">
        Balanced
      </span>
    );
  }
  return (
    <span className="px-2 py-0.5 rounded-full bg-rose-500/15 text-rose-300 text-[11px] font-medium shrink-0">
      Too Large
    </span>
  );
}
