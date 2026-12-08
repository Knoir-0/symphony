import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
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
  Play,
  Plus,
  Power,
  QrCode,
  Radio,
  RefreshCw,
  Server,
  Settings,
  ShieldCheck,
  Smartphone,
  Sparkles,
  Square,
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
  setIdleSharePreset,
  startCatalogDownload,
  startCustomDownload,
  subscribeChatDeltas,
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
  IdleSharePreset,
  ModelsInventorySnapshot,
  PairingPreview,
  RegisteredWorkspace,
} from "./types";
import {
  OrchestrateView,
  type OrchestrateComposeMode,
  type ProjectAddMode,
} from "./components/OrchestrateView";
import { SkillsView } from "./components/SkillsView";
import { SettingsView } from "./components/SettingsView";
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
  | "device"
  | "network"
  | "settings";
type PairingWizardTab = "host" | "join";

export default function App() {
  const [section, setSection] = useState<NavSection>("orchestrate");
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
  const [messages, setMessages] = useState<AgentMessage[]>([]);
  const [selectedModelId, setSelectedModelId] = useState<string>("");
  const [targetNodeId, setTargetNodeId] = useState<string>("auto");
  const [promptInput, setPromptInput] = useState("");
  const [isGenerating, setIsGenerating] = useState(false);
  const [streamingContent, setStreamingContent] = useState("");
  const [lastTurnTps, setLastTurnTps] = useState<number | null>(null);
  const [lastRoutedLabel, setLastRoutedLabel] = useState<string | null>(null);
  const [orchestrateRailOpen, setOrchestrateRailOpen] = useState(true);
  const [composeMode, setComposeMode] = useState<OrchestrateComposeMode>("agent");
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
  const [deviceSensorsOpen, setDeviceSensorsOpen] = useState(false);
  const [deviceIdentityOpen, setDeviceIdentityOpen] = useState(false);
  const [copiedDeviceField, setCopiedDeviceField] = useState<string | null>(
    null,
  );

  const chatEndRef = useRef<HTMLDivElement | null>(null);
  const composerControlsRef = useRef<HTMLDivElement | null>(null);
  const activeGoalRef = useRef<string | null>(null);
  activeGoalRef.current = activeGoalId;
  const isGeneratingRef = useRef<boolean>(false);
  isGeneratingRef.current = isGenerating;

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
    try {
      const list = await listChatSessions();
      setSessions(list);
      if (!activeGoalRef.current && list.length > 0) {
        setActiveGoalId(list[0].id);
        if (list[0].workspace_id) {
          setActiveProjectId(list[0].workspace_id);
          setExpandedProjectIds((prev) => ({
            ...prev,
            [list[0].workspace_id!]: true,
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

  // Load messages whenever activeGoalId changes
  useEffect(() => {
    if (!activeGoalId) {
      setMessages([]);
      return;
    }
    listChatMessages(activeGoalId)
      .then(setMessages)
      .catch((err) => console.error("Failed loading messages:", err));
  }, [activeGoalId]);

  // Subscribe to live streaming deltas from Tauri IPC
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    subscribeChatDeltas((payload) => {
      if (!cancelled && payload.goal_id === activeGoalRef.current) {
        setStreamingContent((prev) => prev + payload.delta);
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      cancelled = true;
      if (unlisten) unlisten();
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
      if (activeGoalRef.current && !isGeneratingRef.current) {
        listChatMessages(activeGoalRef.current)
          .then(setMessages)
          .catch(() => {});
      }
    }, intervalMs);
    return () => window.clearInterval(timer);
  }, [hasActiveDownloads, refreshAll, refreshProjects, refreshSessions]);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages, streamingContent]);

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

  async function handleSelectPreset(preset: IdleSharePreset) {
    setBannerError(null);
    try {
      const policy = await setIdleSharePreset(preset);
      setStatus((prev) => ({
        ...prev,
        share_enabled: policy.share_enabled,
        share_preset: preset,
      }));
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handlePatchIdlePolicy(patch: Partial<IdlePolicyConfig>) {
    setBannerError(null);
    try {
      const current = fleet.local_node.idle_policy;
      const updated = await updateIdlePolicy({ ...current, ...patch });
      setStatus((prev) => ({
        ...prev,
        idle: updated,
        lifecycle_state: updated.state,
        share_enabled: updated.policy.share_enabled,
      }));
      await refreshAll();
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
          `Fast-yield aborted active subtask in ${res.yielded.abort_latency_ms}ms (<500ms contract).`,
        );
      } else {
        setBannerSuccess("Refreshed local preemption state.");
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
      setProjects(remaining);
      if (activeProjectId === project.id) {
        setActiveProjectId(remaining[0]?.id ?? null);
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
      setActiveGoalId(created.id);
      if (targetProjectId) {
        setActiveProjectId(targetProjectId);
        setExpandedProjectIds((prev) => ({
          ...prev,
          [targetProjectId]: true,
        }));
      }
      setMessages([]);
      setMobileProjectsOpen(false);
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleDeleteSession(goalId: string) {
    try {
      await deleteChatSession(goalId);
      const remaining = sessions.filter((s) => s.id !== goalId);
      setSessions(remaining);
      if (activeGoalId === goalId) {
        setActiveGoalId(remaining[0]?.id ?? null);
      }
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleSendPrompt() {
    const text = promptInput.trim();
    if (!text || isGenerating) return;
    setBannerError(null);
    setBannerSuccess(null);
    setRoutePopoverOpen(false);
    setModelPopoverOpen(false);

    try {
      let targetGoalId = activeGoalId;
      if (!targetGoalId) {
        const title = text.length > 44 ? `${text.slice(0, 44)}…` : text;
        const targetProjectId = activeProjectId ?? projects[0]?.id ?? null;
        const created = await createChatSession(title, targetProjectId);
        setSessions((prev) => [created, ...prev]);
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

      const optimisticUser: AgentMessage = {
        id: `optimistic-${Date.now()}`,
        goal_id: targetGoalId,
        task_id: null,
        sender_role: "user",
        sender_node_id: status.node_id,
        content: text,
        created_at: new Date().toISOString(),
      };
      setMessages((prev) => [...prev, optimisticUser]);
      setPromptInput("");
      setStreamingContent("");
      setIsGenerating(true);

      if (!isTauriRuntime()) {
        const demoReply: AgentMessage = {
          id: `demo-${Date.now()}`,
          goal_id: targetGoalId,
          task_id: null,
          sender_role: "conductor",
          sender_node_id: status.node_id,
          content:
            "Running in browser preview mode. Launch via Tauri (`npx tauri dev` or bundled `.app`) to stream tokens locally or across your mTLS 1.3 LAN mesh.",
          created_at: new Date().toISOString(),
        };
        setMessages((prev) => [...prev, demoReply]);
        setIsGenerating(false);
        return;
      }

      // Only send `selectedModelId` hint when targeting local execution (or when local has models).
      const isRemoteExplicit =
        targetNodeId !== "auto" &&
        targetNodeId !== "local" &&
        targetNodeId !== status.node_id;
      const modelHint = isRemoteExplicit
        ? null
        : inventory.installed.length > 0
          ? selectedModelId || null
          : null;

      const turn = await sendChatMessage(
        targetGoalId,
        text,
        modelHint,
        targetNodeId,
        composeMode,
      );
      setLastTurnTps(turn.tok_per_sec);
      if (turn.routed_display_name) {
        setLastRoutedLabel(`${turn.routed_display_name} · ${turn.model_id}`);
      }
      const freshMessages = await listChatMessages(targetGoalId);
      setMessages(freshMessages);
      setStreamingContent("");
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsGenerating(false);
      setStreamingContent("");
    }
  }

  async function handleStopGeneration() {
    await abortChatGeneration();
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
  const activePreset = fleet.local_node.share_preset ?? status.share_preset;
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
    const pid = activeSession?.workspace_id ?? activeProjectId;
    return projects.find((p) => p.id === pid) ?? null;
  }, [projects, activeSession, activeProjectId]);

  return (
    <div className="min-h-screen flex flex-col md:flex-row bg-zinc-950 text-zinc-100">
      {/* Desktop Sidebar */}
      <aside className="hidden md:flex md:w-68 md:border-r border-zinc-800/80 bg-zinc-900/50 p-4 flex-col justify-between shrink-0">
        <div>
          <div className="flex items-center gap-3 px-2 py-1 mb-6">
            <div className="h-9 w-9 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300">
              <Radio className="h-5 w-5" />
            </div>
            <div>
              <h1 className="font-semibold tracking-tight text-base">
                Symphony
              </h1>
              <p className="text-xs text-zinc-400">
                Local Compute Mesh · v0.1
              </p>
            </div>
          </div>

          <nav className="grid grid-cols-2 md:grid-cols-1 gap-1.5">
            <NavButton
              active={section === "orchestrate"}
              onClick={() => setSection("orchestrate")}
              icon={<TerminalSquare className="h-4 w-4" />}
              label="Orchestrate"
            />
            <NavButton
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
            <NavButton
              active={section === "skills"}
              onClick={() => setSection("skills")}
              icon={<Sparkles className="h-4 w-4" />}
              label="Intelligence"
              badge="16+"
            />
            <NavButton
              active={section === "device"}
              onClick={() => setSection("device")}
              icon={
                isAndroidHost ? (
                  <Smartphone className="h-4 w-4" />
                ) : (
                  <Laptop className="h-4 w-4" />
                )
              }
              label="Device"
              badge={status.share_enabled ? "ON" : "OFF"}
            />
            <NavButton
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
            <NavButton
              active={section === "settings"}
              onClick={() => setSection("settings")}
              icon={<Settings className="h-4 w-4" />}
              label="Settings"
            />
          </nav>
        </div>

        {/* Engine, Mesh & Runtime Status Indicator */}
        <div className="hidden md:block mt-6 rounded-xl border border-zinc-800 bg-zinc-900/80 p-3.5 text-xs space-y-2.5">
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
      </aside>

      {/* Mobile Safe-Area Top Header */}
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

      {/* Main Content */}
      <main className="flex-1 flex flex-col min-w-0 md:max-h-screen md:overflow-y-auto px-4 pt-4 pb-24 md:p-7">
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
              {section === "orchestrate" && "Orchestrate"}
              {section === "models" && "Models"}
              {section === "skills" && "Intelligence"}
              {section === "device" && "Device"}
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

        {bannerError && (
          <div className="mt-4 rounded-xl border border-rose-500/40 bg-rose-950/30 px-4 py-3 text-xs text-rose-200 flex items-start justify-between gap-3">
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
          <div className="mt-4 rounded-xl border border-emerald-500/40 bg-emerald-950/30 px-4 py-3 text-xs text-emerald-200 flex items-start justify-between gap-3">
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
            routePopoverOpen={routePopoverOpen}
            modelPopoverOpen={modelPopoverOpen}
            targetNodeId={targetNodeId}
            selectedModelId={selectedModelId}
            isModelBusy={isModelBusy}
            promptInput={promptInput}
            isGenerating={isGenerating}
            streamingContent={streamingContent}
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
                    <div className="flex items-center gap-2">
                      <span className="text-xs font-semibold text-zinc-200">
                        Installed Models
                      </span>
                      <span className="text-[11px] font-mono text-zinc-400">
                        {inventory.installed.length} local ·{" "}
                        {formatBytes(totalDiskBytes)}
                      </span>
                    </div>
                    {sup.state === "ready" && (
                      <button
                        type="button"
                        onClick={() => setSection("orchestrate")}
                        className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-xs text-zinc-300 transition"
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

                      return (
                        <div key={m.model_id}>
                          <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                            <div className="flex items-start gap-3 min-w-0 flex-1">
                              <div
                                className={`h-8 w-8 rounded-xl border flex items-center justify-center shrink-0 mt-0.5 ${
                                  isLoaded
                                    ? "border-emerald-500/35 bg-emerald-500/10 text-emerald-300"
                                    : "border-zinc-800 bg-zinc-950/70 text-zinc-400"
                                }`}
                              >
                                <Cpu className="h-4 w-4" />
                              </div>

                              <div className="min-w-0 flex-1">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  <span className="text-xs font-semibold text-zinc-100 truncate">
                                    {m.display_name}
                                  </span>
                                  <span className="px-1.5 py-0.5 rounded bg-zinc-800 text-[10px] font-mono text-zinc-300">
                                    {m.quantization}
                                  </span>
                                  {isLoaded && (
                                    <span className="px-1.5 py-0.5 rounded-md bg-emerald-500/15 text-emerald-300 text-[10px] font-medium">
                                      Loaded
                                    </span>
                                  )}
                                  {fromLan && (
                                    <span className="px-1.5 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[10px] font-medium">
                                      LAN Cached
                                    </span>
                                  )}
                                </div>
                                <div className="text-[11px] text-zinc-400 font-mono truncate mt-0.5">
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

                            <div className="flex flex-wrap items-center gap-2 shrink-0">
                              {isLoaded ? (
                                <button
                                  type="button"
                                  disabled={
                                    isModelBusy === "__unload__" || isDeleting
                                  }
                                  onClick={handleUnloadModel}
                                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-emerald-500/15 hover:bg-emerald-500/25 border border-emerald-400/30 disabled:opacity-50 text-emerald-200 text-xs font-medium transition"
                                >
                                  <CheckCircle2 className="h-3.5 w-3.5" />
                                  Unload
                                </button>
                              ) : (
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
                              )}

                              <button
                                type="button"
                                disabled={isDeleting}
                                onClick={() =>
                                  setConfirmDeleteModelId(
                                    isConfirmingDelete ? null : m.model_id,
                                  )
                                }
                                className={`inline-flex items-center gap-1 px-2 py-1 rounded-lg text-xs transition disabled:opacity-50 ${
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
                                onClick={() => toggleModelExpanded(m.model_id)}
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
                  return "Yielding";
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
                        onClick={() => setSection("device")}
                        className="px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs transition"
                      >
                        Device Settings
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

        {/* 4. DEVICE VIEW (B3 · Quiet Card Stack) */}
        {section === "device" &&
          (() => {
            const localNode = fleet.local_node;
            const idleStatus = localNode.idle_status;
            const idlePolicy = localNode.idle_policy;
            const snap = idleStatus.snapshot;
            const nodeState = localNode.manifest.state;
            const nowEpochSecs = Math.floor(Date.now() / 1000);
            const pausedUntil = idlePolicy.paused_until_epoch_secs ?? null;
            const snoozeRemainingSecs =
              pausedUntil != null && pausedUntil > nowEpochSecs
                ? pausedUntil - nowEpochSecs
                : 0;
            const isSnoozed = snoozeRemainingSecs > 0;
            const isPaused =
              activePreset === "paused" || !idlePolicy.share_enabled;
            const shareWhileActive = Boolean(idlePolicy.share_while_active);
            const scheduleEnabled = Boolean(idlePolicy.schedule_enabled);
            const scheduleStart = idlePolicy.schedule_start_hour ?? 22;
            const scheduleEnd = idlePolicy.schedule_end_hour ?? 7;
            const currentHour = new Date().getHours();
            const withinSchedule = !scheduleEnabled
              ? true
              : scheduleStart === scheduleEnd
                ? true
                : scheduleStart < scheduleEnd
                  ? currentHour >= scheduleStart && currentHour < scheduleEnd
                  : currentHour >= scheduleStart || currentHour < scheduleEnd;
            const speedCap = idlePolicy.max_tok_per_sec ?? null;

            const formatHour = (h: number) => {
              const norm = ((h % 24) + 24) % 24;
              if (norm === 0) return "12 AM";
              if (norm === 12) return "12 PM";
              return norm < 12 ? `${norm} AM` : `${norm - 12} PM`;
            };

            const formatSnoozeRemaining = (secs: number) => {
              const mins = Math.max(1, Math.ceil(secs / 60));
              if (mins < 60) return `${mins}m`;
              const hrs = Math.floor(mins / 60);
              const rem = mins % 60;
              return rem > 0 ? `${hrs}h ${rem}m` : `${hrs}h`;
            };

            const delayLabel =
              idlePolicy.idle_delay_secs === 0
                ? "0s"
                : `${Math.round(idlePolicy.idle_delay_secs / 60)} min`;

            const heroHeadline = isPaused
              ? "Compute sharing is paused"
              : isSnoozed
                ? `Snoozed for ${formatSnoozeRemaining(snoozeRemainingSecs)}`
                : !withinSchedule
                  ? `Outside sharing window (${formatHour(scheduleStart)}–${formatHour(scheduleEnd)})`
                  : idleStatus.thermal_throttled
                    ? `Paced to ${idleStatus.throttle_target_tok_per_sec?.toFixed(1) ?? "8.0"} tok/s due to temperature`
                    : (idleStatus.thermal_cooldown_remaining_secs ?? 0) > 0
                      ? `Thermal cooldown active (${idleStatus.thermal_cooldown_remaining_secs}s left)`
                      : nodeState === "COMPUTING"
                        ? "Actively sharing compute with the mesh"
                        : nodeState === "MODEL_WARM"
                          ? "Model warm and ready for mesh tasks"
                          : nodeState === "IDLE_ELIGIBLE"
                            ? shareWhileActive
                              ? "Dedicated mode active — ready to share"
                              : "Idle and ready to share compute"
                            : nodeState === "YIELDING"
                              ? "Yielding back to you (<500ms)"
                              : shareWhileActive
                                ? "Dedicated mode active — ready to share"
                                : `Waiting for ${delayLabel} idle to share`;

            const batteryTempC =
              status.android_runtime?.battery_temp_c ??
              snap.power.battery_temp_c ??
              null;
            const siliconTempC = snap.power.silicon_temp_c ?? null;
            const gpuTempC = snap.power.gpu_temp_c ?? null;
            const peakSiliconTempC =
              siliconTempC != null && gpuTempC != null
                ? Math.max(siliconTempC, gpuTempC)
                : (siliconTempC ?? gpuTempC);
            const maxSiliconTempC =
              idlePolicy.max_silicon_temp_celsius ??
              (status.hardware.platform === "linux_arm64"
                ? 82
                : isAndroidHost
                  ? 80
                  : 95);
            const powerText = snap.power.on_ac
              ? `AC Power (${snap.power.battery_pct}%)`
              : `Battery ${snap.power.battery_pct}%`;
            const siliconReadingText =
              siliconTempC != null && gpuTempC != null
                ? `CPU ${Math.round(siliconTempC)}°C · GPU ${Math.round(gpuTempC)}°C`
                : siliconTempC != null
                  ? `${siliconTempC.toFixed(1)}°C`
                  : gpuTempC != null
                    ? `GPU ${gpuTempC.toFixed(1)}°C`
                    : snap.power.thermal;
            const batteryThermalText =
              batteryTempC != null
                ? `${batteryTempC.toFixed(1)}°C (${snap.power.thermal})`
                : snap.power.thermal;
            const thermalText =
              peakSiliconTempC != null
                ? `${siliconReadingText} (${snap.power.thermal})`
                : batteryThermalText;

            const idlePass =
              !isPaused &&
              !isSnoozed &&
              (shareWhileActive ||
                snap.user_idle_secs >= idlePolicy.idle_delay_secs);
            const powerPass = snap.power.on_ac
              ? true
              : !idlePolicy.require_ac_power &&
                snap.power.battery_pct >=
                  idlePolicy.min_battery_pct_when_unplugged;
            const thermalPass =
              (idleStatus.thermal_cooldown_remaining_secs ?? 0) === 0 &&
              idleStatus.blocking_reason !== "thermal_spike" &&
              snap.power.thermal !== "serious" &&
              snap.power.thermal !== "critical" &&
              (batteryTempC == null ||
                batteryTempC <= idlePolicy.max_battery_temp_celsius);
            const activityPass = isAndroidHost
              ? !snap.screen_interactive
              : !idlePolicy.game_guard || !snap.active_game_detected;

            const thermalDetail =
              peakSiliconTempC != null
                ? `${siliconReadingText} / ${maxSiliconTempC.toFixed(0)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
                : batteryTempC != null
                  ? `${batteryTempC.toFixed(1)}°C / ${idlePolicy.max_battery_temp_celsius.toFixed(0)}°C${idleStatus.thermal_throttled ? " · Pacing" : ""}`
                  : `${snap.power.thermal} (≤${(isAndroidHost ? idlePolicy.max_battery_temp_celsius : maxSiliconTempC).toFixed(0)}°C)`;

            const guardrailChecks = [
              {
                label: shareWhileActive ? "Dedicated" : "Idle",
                pass: idlePass,
                detail: isPaused
                  ? "Paused"
                  : isSnoozed
                    ? `Snoozed (${formatSnoozeRemaining(snoozeRemainingSecs)})`
                    : shareWhileActive
                      ? "Active OK"
                      : `${snap.user_idle_secs}s / ${idlePolicy.idle_delay_secs}s`,
              },
              {
                label: "Power",
                pass: powerPass,
                detail: powerText,
              },
              {
                label: "Thermal",
                pass: thermalPass,
                detail: thermalDetail,
              },
              {
                label: scheduleEnabled
                  ? "Schedule"
                  : isAndroidHost
                    ? "Screen"
                    : "Game Guard",
                pass: scheduleEnabled
                  ? withinSchedule && activityPass
                  : activityPass,
                detail: scheduleEnabled
                  ? withinSchedule
                    ? `${formatHour(scheduleStart)}–${formatHour(scheduleEnd)}`
                    : `Next ${formatHour(scheduleStart)}`
                  : isAndroidHost
                    ? snap.screen_interactive
                      ? "Screen On"
                      : "Screen Off"
                    : snap.active_game_detected
                      ? snap.active_game_label ?? "Game Active"
                      : "Clear",
              },
            ];

            const holdingChecks = guardrailChecks.filter((c) => !c.pass);
            const allGuardrailsPass =
              !isPaused && !isSnoozed && holdingChecks.length === 0;

            const statePillClass = isPaused
              ? "bg-zinc-800 border-zinc-700 text-zinc-300"
              : isSnoozed || !withinSchedule
                ? "bg-amber-500/15 border-amber-400/35 text-amber-200"
                : idleStatus.thermal_throttled ||
                    (idleStatus.thermal_cooldown_remaining_secs ?? 0) > 0
                  ? "bg-amber-500/15 border-amber-400/35 text-amber-200"
                  : nodeState === "COMPUTING" || nodeState === "IDLE_ELIGIBLE"
                    ? "bg-emerald-500/15 border-emerald-400/35 text-emerald-200"
                    : nodeState === "YIELDING"
                      ? "bg-rose-500/15 border-rose-400/35 text-rose-200"
                      : "bg-violet-500/15 border-violet-400/35 text-violet-200";

            const statePillLabel = isPaused
              ? "PAUSED"
              : isSnoozed
                ? "SNOOZED"
                : !withinSchedule
                  ? "SCHEDULED"
                  : idleStatus.thermal_throttled
                    ? "THERMAL PACING"
                    : nodeState;

            const keystoreLabel =
              localNode.secret_backend === "android_keystore"
                ? "Android Keystore"
                : localNode.secret_backend === "os_keychain"
                  ? "OS Keychain"
                  : "0600 Local Vault";

            const usablePct =
              status.hardware.total_ram_mb > 0
                ? Math.min(
                    100,
                    Math.round(
                      (status.hardware.usable_mem_mb /
                        status.hardware.total_ram_mb) *
                        100,
                    ),
                  )
                : 0;

            const delayOptions = [
              { secs: 0, label: "0s" },
              { secs: 60, label: "1m" },
              { secs: 300, label: "5m" },
              { secs: 600, label: "10m" },
              { secs: 900, label: "15m" },
            ];

            const presetModes: Array<{
              id: IdleSharePreset;
              label: string;
              sub: string;
            }> = [
              {
                id: "plugged_in_only",
                label: "Plugged-in Only",
                sub: "AC power only",
              },
              {
                id: "always_when_idle",
                label: "Always when Idle",
                sub: `AC or ≥${idlePolicy.min_battery_pct_when_unplugged}% battery`,
              },
              {
                id: "paused",
                label: "Paused",
                sub: "Private use only",
              },
            ];

            return (
              <section className="mt-6 space-y-4 max-w-3xl">
                {/* 1. Calm Hero & Sharing Mode Card */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 md:p-6 space-y-4">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="space-y-1 min-w-0">
                      <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
                        <span className="font-medium text-zinc-300">
                          {localNode.manifest.display_name}
                        </span>
                        <span>·</span>
                        <span className="font-mono">
                          {status.hardware.os}/{status.hardware.arch} ·{" "}
                          {status.hardware.recommended_backend}
                        </span>
                        {localNode.is_ca_issuer && (
                          <span className="px-1.5 py-0.5 rounded-md bg-emerald-500/15 text-emerald-300 text-[11px] font-medium">
                            Root CA
                          </span>
                        )}
                      </div>
                      <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
                        {heroHeadline}
                      </h3>
                      <p className="text-xs text-zinc-400">
                        Model:{" "}
                        <span className="font-mono text-zinc-200">
                          {localNode.manifest.compute.loaded_model ?? "None"}
                        </span>{" "}
                        · {powerText} · {thermalText}
                      </p>
                    </div>

                    <div className="flex flex-wrap items-center gap-2 shrink-0">
                      <span
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[11px] font-mono font-medium ${statePillClass}`}
                      >
                        {nodeState === "COMPUTING" && !isPaused && (
                          <span className="h-1.5 w-1.5 rounded-full bg-emerald-400 animate-pulse" />
                        )}
                        {statePillLabel}
                      </span>

                      {(nodeState === "COMPUTING" ||
                        nodeState === "MODEL_WARM") &&
                        !isPaused && (
                          <button
                            type="button"
                            onClick={handleTriggerFastYield}
                            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-rose-500/15 hover:bg-rose-500/25 border border-rose-400/35 text-rose-200 text-xs font-medium transition"
                          >
                            <Square className="h-3 w-3" />
                            Yield Now
                          </button>
                        )}
                    </div>
                  </div>

                  {/* 3 Calm Mode Cards */}
                  <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                    {presetModes.map((mode) => {
                      const selected = activePreset === mode.id;
                      return (
                        <button
                          key={mode.id}
                          type="button"
                          onClick={() => handleSelectPreset(mode.id)}
                          className={`rounded-xl border p-3 text-left transition ${
                            selected
                              ? "border-violet-400/50 bg-violet-500/10"
                              : "border-zinc-800 bg-zinc-950/50 hover:bg-zinc-950/90 hover:border-zinc-700"
                          }`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span
                              className={`text-xs font-semibold ${
                                selected ? "text-violet-200" : "text-zinc-200"
                              }`}
                            >
                              {mode.label}
                            </span>
                            <span
                              className={`h-2.5 w-2.5 rounded-full border ${
                                selected
                                  ? "border-violet-400 bg-violet-400"
                                  : "border-zinc-600 bg-transparent"
                              }`}
                            />
                          </div>
                          <div className="text-[11px] text-zinc-400 mt-0.5">
                            {mode.sub}
                          </div>
                        </button>
                      );
                    })}
                  </div>

                  {/* Quick Temporary Pause / Snooze Bar */}
                  {!isPaused && (
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-zinc-800/90 bg-zinc-950/50 px-3.5 py-2 text-xs">
                      {isSnoozed ? (
                        <>
                          <span className="text-amber-200">
                            Temporarily paused · resumes automatically in{" "}
                            <span className="font-mono font-semibold">
                              {formatSnoozeRemaining(snoozeRemainingSecs)}
                            </span>
                          </span>
                          <button
                            type="button"
                            onClick={() =>
                              handlePatchIdlePolicy({
                                paused_until_epoch_secs: null,
                              })
                            }
                            className="px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                          >
                            Resume Now
                          </button>
                        </>
                      ) : (
                        <>
                          <span className="text-zinc-400">
                            Need uninterrupted focus? Snooze sharing:
                          </span>
                          <div className="inline-flex items-center gap-1">
                            {[
                              { mins: 30, label: "30m" },
                              { mins: 60, label: "1h" },
                              { mins: 240, label: "4h" },
                            ].map((opt) => (
                              <button
                                key={opt.mins}
                                type="button"
                                onClick={() =>
                                  handlePatchIdlePolicy({
                                    paused_until_epoch_secs:
                                      Math.floor(Date.now() / 1000) +
                                      opt.mins * 60,
                                  })
                                }
                                className="px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 hover:text-zinc-100 font-mono text-[11px] transition"
                              >
                                {opt.label}
                              </button>
                            ))}
                          </div>
                        </>
                      )}
                    </div>
                  )}

                  {/* Collapsible Sensor Health Summary */}
                  <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
                    <button
                      type="button"
                      onClick={() => setDeviceSensorsOpen((prev) => !prev)}
                      className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs hover:bg-zinc-900/50 transition"
                    >
                      <span className="inline-flex items-center gap-2 font-medium text-zinc-200 text-left">
                        <span
                          className={`h-2 w-2 rounded-full shrink-0 ${
                            isPaused
                              ? "bg-zinc-500"
                              : allGuardrailsPass
                                ? "bg-emerald-400"
                                : "bg-amber-400"
                          }`}
                        />
                        {isPaused
                          ? "Sensors on standby (sharing paused)"
                          : isSnoozed
                            ? `Sharing snoozed (${formatSnoozeRemaining(snoozeRemainingSecs)} remaining)`
                            : allGuardrailsPass
                              ? `All 4 guardrails passing · ${thermalText} · ${powerText}${speedCap != null ? ` · ${speedCap.toFixed(0)} tok/s cap` : ""}`
                              : `${holdingChecks.length} guardrail${holdingChecks.length > 1 ? "s" : ""} holding (${holdingChecks.map((c) => c.label).join(", ")})`}
                      </span>
                      <span className="inline-flex items-center gap-1 text-zinc-400 shrink-0">
                        {deviceSensorsOpen ? "Hide" : "Inspect"}
                        {deviceSensorsOpen ? (
                          <ChevronDown className="h-3.5 w-3.5" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" />
                        )}
                      </span>
                    </button>

                    {deviceSensorsOpen && (
                      <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 space-y-3">
                        <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                          {guardrailChecks.map((check) => (
                            <div
                              key={check.label}
                              className="rounded-lg bg-zinc-900/70 border border-zinc-800/80 px-2.5 py-2"
                            >
                              <div className="text-[11px] text-zinc-400">
                                {check.label}
                              </div>
                              <div
                                className={`text-xs font-mono font-medium mt-0.5 truncate ${
                                  check.pass
                                    ? "text-emerald-300"
                                    : "text-amber-300"
                                }`}
                              >
                                {check.detail}
                              </div>
                            </div>
                          ))}
                        </div>

                        {(fleet.recent_yield_events?.length ?? 0) > 0 && (
                          <div className="space-y-1.5 pt-1">
                            <div className="text-[11px] font-medium text-zinc-400">
                              Recent Fast-Yield Handoffs (&lt;500ms SLA)
                            </div>
                            {fleet.recent_yield_events!.slice(0, 3).map((ev) => (
                              <div
                                key={`${ev.lease_id}-${ev.occurred_at}`}
                                className="flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono text-zinc-300 bg-zinc-900/70 rounded-lg px-2.5 py-1.5"
                              >
                                <span>
                                  {nodeDisplayLookup.get(ev.worker_node_id) ??
                                    ev.worker_node_id}{" "}
                                  · {ev.reason} · {ev.generated_tokens} tok
                                </span>
                                <span className="text-emerald-300">
                                  evicted in {ev.abort_latency_ms}ms
                                </span>
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                </div>

                {/* 2. Grouped Preferences Card (Chips, Steppers, Switches) */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80">
                  {/* Share While Active (Dedicated Node Mode) */}
                  <div className="p-4 flex items-center justify-between gap-3">
                    <div>
                      <div className="text-xs font-medium text-zinc-100">
                        Share While Active (Dedicated Mode)
                      </div>
                      <div className="text-[11px] text-zinc-400">
                        Keep serving mesh tasks while using this device
                        (thermal, power &amp; game guards still apply)
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={shareWhileActive}
                      onChange={(next) =>
                        handlePatchIdlePolicy({ share_while_active: next })
                      }
                      label="Share While Active (Dedicated Mode)"
                    />
                  </div>

                  {/* Idle Delay Chips (hidden when Dedicated Mode is active) */}
                  {!shareWhileActive && (
                    <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                      <div>
                        <div className="text-xs font-medium text-zinc-100">
                          Idle Delay
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Wait time before accepting peer inference
                        </div>
                      </div>
                      <div className="inline-flex rounded-xl border border-zinc-800 bg-zinc-950 p-1 gap-1">
                        {delayOptions.map((opt) => {
                          const active = idlePolicy.idle_delay_secs === opt.secs;
                          return (
                            <button
                              key={opt.secs}
                              type="button"
                              onClick={() =>
                                handlePatchIdlePolicy({
                                  idle_delay_secs: opt.secs,
                                })
                              }
                              className={`px-2.5 py-1 rounded-lg text-xs font-mono transition ${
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
                  )}

                  {/* Fan & Speed Cap Chips */}
                  <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                    <div>
                      <div className="text-xs font-medium text-zinc-100">
                        Fan &amp; Speed Cap
                      </div>
                      <div className="text-[11px] text-zinc-400">
                        Limit generation rate to keep fans quiet even below
                        thermal ceiling
                      </div>
                    </div>
                    <div className="inline-flex rounded-xl border border-zinc-800 bg-zinc-950 p-1 gap-1">
                      {[
                        { cap: 12 as number | null, label: "Quiet (12)" },
                        { cap: 25 as number | null, label: "Balanced (25)" },
                        { cap: null as number | null, label: "Full Speed" },
                      ].map((opt) => {
                        const active =
                          opt.cap === null
                            ? speedCap == null
                            : speedCap != null &&
                              Math.abs(speedCap - opt.cap) < 0.5;
                        return (
                          <button
                            key={opt.label}
                            type="button"
                            onClick={() =>
                              handlePatchIdlePolicy({
                                max_tok_per_sec: opt.cap,
                              })
                            }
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

                  {/* Sharing Schedule (Quiet Hours) */}
                  <div className="p-4 space-y-3">
                    <div className="flex items-center justify-between gap-3">
                      <div>
                        <div className="text-xs font-medium text-zinc-100">
                          Sharing Schedule
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Restrict sharing to specific local hours (e.g.
                          overnight)
                        </div>
                      </div>
                      <ToggleSwitch
                        checked={scheduleEnabled}
                        onChange={(next) =>
                          handlePatchIdlePolicy({
                            schedule_enabled: next,
                            schedule_start_hour: scheduleStart,
                            schedule_end_hour: scheduleEnd,
                          })
                        }
                        label="Sharing Schedule"
                      />
                    </div>

                    {scheduleEnabled && (
                      <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-zinc-800/90 bg-zinc-950/60 px-3 py-2.5 text-xs">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-zinc-400">Allow from</span>
                          <select
                            value={scheduleStart}
                            onChange={(e) =>
                              handlePatchIdlePolicy({
                                schedule_start_hour: Number(e.target.value),
                              })
                            }
                            className="rounded-lg bg-zinc-900 border border-zinc-700 px-2 py-1 text-xs font-mono text-zinc-100"
                          >
                            {Array.from({ length: 24 }, (_, h) => (
                              <option key={h} value={h}>
                                {formatHour(h)}
                              </option>
                            ))}
                          </select>
                          <span className="text-zinc-400">to</span>
                          <select
                            value={scheduleEnd}
                            onChange={(e) =>
                              handlePatchIdlePolicy({
                                schedule_end_hour: Number(e.target.value),
                              })
                            }
                            className="rounded-lg bg-zinc-900 border border-zinc-700 px-2 py-1 text-xs font-mono text-zinc-100"
                          >
                            {Array.from({ length: 24 }, (_, h) => (
                              <option key={h} value={h}>
                                {formatHour(h)}
                              </option>
                            ))}
                          </select>
                        </div>

                        <div className="inline-flex items-center gap-1">
                          <button
                            type="button"
                            onClick={() =>
                              handlePatchIdlePolicy({
                                schedule_start_hour: 22,
                                schedule_end_hour: 7,
                              })
                            }
                            className="px-2 py-1 rounded-md border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-[11px] text-zinc-300 transition"
                          >
                            Overnight
                          </button>
                          <button
                            type="button"
                            onClick={() =>
                              handlePatchIdlePolicy({
                                schedule_start_hour: 9,
                                schedule_end_hour: 18,
                              })
                            }
                            className="px-2 py-1 rounded-md border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-[11px] text-zinc-300 transition"
                          >
                            Workday
                          </button>
                        </div>
                      </div>
                    )}
                  </div>

                  {/* Unplugged Battery Floor Stepper (when Always when Idle) */}
                  {activePreset === "always_when_idle" && (
                    <div className="p-4 flex items-center justify-between gap-3">
                      <div>
                        <div className="text-xs font-medium text-zinc-100">
                          Unplugged Battery Floor
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Pause sharing on battery below this charge
                        </div>
                      </div>
                      <div className="inline-flex items-center gap-1.5 rounded-xl border border-zinc-800 bg-zinc-950 px-1.5 py-1">
                        <button
                          type="button"
                          onClick={() =>
                            handlePatchIdlePolicy({
                              min_battery_pct_when_unplugged: Math.max(
                                15,
                                idlePolicy.min_battery_pct_when_unplugged - 5,
                              ),
                            })
                          }
                          className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
                          aria-label="Decrease battery floor"
                        >
                          −
                        </button>
                        <span className="text-xs font-mono font-semibold text-zinc-100 w-10 text-center tabular-nums">
                          {idlePolicy.min_battery_pct_when_unplugged}%
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            handlePatchIdlePolicy({
                              min_battery_pct_when_unplugged: Math.min(
                                90,
                                idlePolicy.min_battery_pct_when_unplugged + 5,
                              ),
                            })
                          }
                          className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
                          aria-label="Increase battery floor"
                        >
                          +
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Silicon Thermal Ceiling Stepper (Desktop / Laptop / SBC) */}
                  {!isAndroidHost && (
                    <div className="p-4 flex items-center justify-between gap-3">
                      <div>
                        <div className="text-xs font-medium text-zinc-100">
                          Silicon Thermal Ceiling
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Pace near limit; cool down after sustained CPU/GPU
                          spike · Current: {siliconReadingText}
                        </div>
                      </div>
                      <div className="inline-flex items-center gap-1.5 rounded-xl border border-zinc-800 bg-zinc-950 px-1.5 py-1">
                        <button
                          type="button"
                          onClick={() =>
                            handlePatchIdlePolicy({
                              max_silicon_temp_celsius: Math.max(
                                70,
                                Math.round(maxSiliconTempC) - 1,
                              ),
                            })
                          }
                          className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
                          aria-label="Decrease silicon thermal ceiling"
                        >
                          −
                        </button>
                        <span className="text-xs font-mono font-semibold text-zinc-100 w-10 text-center tabular-nums">
                          {Math.round(maxSiliconTempC)}°C
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            handlePatchIdlePolicy({
                              max_silicon_temp_celsius: Math.min(
                                100,
                                Math.round(maxSiliconTempC) + 1,
                              ),
                            })
                          }
                          className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
                          aria-label="Increase silicon thermal ceiling"
                        >
                          +
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Battery Thermal Ceiling Stepper (Android / hosts exposing Li-ion temp) */}
                  {(isAndroidHost || batteryTempC != null) && (
                    <div className="p-4 flex items-center justify-between gap-3">
                      <div>
                        <div className="text-xs font-medium text-zinc-100">
                          Battery Thermal Ceiling
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Protect battery cells above limit · Current:{" "}
                          {batteryThermalText}
                        </div>
                      </div>
                      <div className="inline-flex items-center gap-1.5 rounded-xl border border-zinc-800 bg-zinc-950 px-1.5 py-1">
                        <button
                          type="button"
                          onClick={() =>
                            handlePatchIdlePolicy({
                              max_battery_temp_celsius: Math.max(
                                35,
                                Math.round(idlePolicy.max_battery_temp_celsius) -
                                  1,
                              ),
                            })
                          }
                          className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
                          aria-label="Decrease battery thermal ceiling"
                        >
                          −
                        </button>
                        <span className="text-xs font-mono font-semibold text-zinc-100 w-10 text-center tabular-nums">
                          {Math.round(idlePolicy.max_battery_temp_celsius)}°C
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            handlePatchIdlePolicy({
                              max_battery_temp_celsius: Math.min(
                                50,
                                Math.round(idlePolicy.max_battery_temp_celsius) +
                                  1,
                              ),
                            })
                          }
                          className="h-6 w-6 rounded-lg hover:bg-zinc-800 text-zinc-300 text-xs font-semibold transition"
                          aria-label="Increase battery thermal ceiling"
                        >
                          +
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Keep Model Warm on AC */}
                  <div className="p-4 flex items-center justify-between gap-3">
                    <div>
                      <div className="text-xs font-medium text-zinc-100">
                        Keep Model Warm on AC
                      </div>
                      <div className="text-[11px] text-zinc-400">
                        Skip cold-load latency while plugged in
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={idlePolicy.keep_model_warm}
                      onChange={(next) =>
                        handlePatchIdlePolicy({ keep_model_warm: next })
                      }
                      label="Keep Model Warm on AC"
                    />
                  </div>

                  {/* Game Process Guard */}
                  {!isAndroidHost && (
                    <div className="p-4 flex items-center justify-between gap-3">
                      <div>
                        <div className="text-xs font-medium text-zinc-100">
                          Game Process Guard
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Instantly yield in &lt;500ms if a fullscreen game
                          launches
                        </div>
                      </div>
                      <ToggleSwitch
                        checked={idlePolicy.game_guard}
                        onChange={(next) =>
                          handlePatchIdlePolicy({ game_guard: next })
                        }
                        label="Game Process Guard"
                      />
                    </div>
                  )}
                </div>

                {/* 3. Unified System, Runtime & Identity Card */}
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                  {/* Background Runtime Row */}
                  {isAndroidHost ? (
                    <div className="p-4 space-y-3">
                      <div className="flex flex-wrap items-start justify-between gap-3">
                        <div className="space-y-0.5">
                          <div className="flex items-center gap-2">
                            <Smartphone className="h-3.5 w-3.5 text-violet-400" />
                            <span className="text-xs font-medium text-zinc-100">
                              Android Foreground Service
                            </span>
                            <span
                              className={`px-2 py-0.5 rounded-full text-[11px] font-medium ${
                                status.android_runtime?.service_running
                                  ? "bg-emerald-500/15 text-emerald-300"
                                  : "bg-zinc-800 text-zinc-400"
                              }`}
                            >
                              {status.android_runtime?.service_running
                                ? "Active"
                                : "Standby"}
                            </span>
                          </div>
                          <div className="text-[11px] text-zinc-400">
                            Locks:{" "}
                            <span className="font-mono text-zinc-300">
                              {status.android_runtime?.wake_lock_held
                                ? "HELD (Charging + Screen Off)"
                                : "RELEASED (Zero Drain)"}
                            </span>{" "}
                            · Doze:{" "}
                            <span className="font-mono text-zinc-300">
                              {status.android_runtime
                                ?.ignoring_battery_optimizations
                                ? "Exempted"
                                : "Standard"}
                            </span>
                          </div>
                        </div>

                        <div className="flex flex-wrap items-center gap-2">
                          <button
                            type="button"
                            disabled={isServiceBusy}
                            onClick={handleToggleAndroidFgs}
                            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                          >
                            <Activity className="h-3.5 w-3.5" />
                            {status.android_runtime?.service_running
                              ? "Stop Service"
                              : "Start Service"}
                          </button>

                          {!status.android_runtime
                            ?.ignoring_battery_optimizations && (
                            <button
                              type="button"
                              onClick={handleRequestDozeExemption}
                              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-amber-400/35 bg-amber-500/15 hover:bg-amber-500/25 text-amber-200 text-xs font-medium transition"
                            >
                              <ShieldCheck className="h-3.5 w-3.5" />
                              Exempt Doze
                            </button>
                          )}
                        </div>
                      </div>
                    </div>
                  ) : (
                    <div className="p-4 flex flex-wrap items-center justify-between gap-3">
                      <div className="space-y-0.5 min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <Server className="h-3.5 w-3.5 text-violet-400" />
                          <span className="text-xs font-medium text-zinc-100">
                            Background &amp; Startup
                          </span>
                          <span className="px-2 py-0.5 rounded-full text-[11px] font-medium bg-emerald-500/15 text-emerald-300">
                            In-Process · :{status.daemon_port}
                          </span>
                        </div>
                        <div className="text-[11px] text-zinc-400">
                          Closing the window keeps Symphony running in the system tray. Use Quit from the tray menu to stop completely.
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          disabled={isServiceBusy}
                          onClick={handleToggleAutostart}
                          className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium transition disabled:opacity-50 ${
                            status.autostart_enabled
                              ? "bg-emerald-500/15 text-emerald-300 border border-emerald-500/35 hover:bg-emerald-500/25"
                              : "bg-zinc-800 hover:bg-zinc-700 text-zinc-100"
                          }`}
                        >
                          <Activity className="h-3 w-3" />
                          {status.autostart_enabled
                            ? "Launch at Login: On"
                            : "Launch at Login: Off"}
                        </button>
                      </div>
                    </div>
                  )}

                  {/* Memory Footprint Row */}
                  <div className="p-4 space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                      <span className="text-zinc-300 font-medium">
                        Usable Memory
                      </span>
                      <span className="font-mono text-zinc-200">
                        {(status.hardware.usable_mem_mb / 1024).toFixed(1)} /{" "}
                        {(status.hardware.total_ram_mb / 1024).toFixed(1)} GB
                      </span>
                    </div>
                    <div className="h-1.5 w-full rounded-full bg-zinc-800 overflow-hidden">
                      <div
                        className="h-full rounded-full bg-violet-500"
                        style={{ width: `${usablePct}%` }}
                      />
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-zinc-400">
                      <span>
                        {localNode.cached_models.length} LAN cached GGUF(s)
                      </span>
                      <span>
                        Conductor:{" "}
                        <span className="font-mono text-zinc-300">
                          {electedConductor
                            ? `${electedConductor.display_name} (${electedConductor.total_score.toFixed(1)})`
                            : "Awaiting Model"}
                        </span>
                      </span>
                    </div>
                  </div>

                  {/* Collapsible Hardware, Mesh Identity & Security */}
                  <div>
                    <button
                      type="button"
                      onClick={() => setDeviceIdentityOpen((prev) => !prev)}
                      className="w-full p-4 flex items-center justify-between gap-3 text-left hover:bg-zinc-800/40 transition"
                    >
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-zinc-100">
                          Mesh Identity, Hardware &amp; Certificates
                        </div>
                        <div className="text-[11px] text-zinc-400 truncate mt-0.5">
                          {keystoreLabel} · {localNode.primary_lan_endpoint} ·{" "}
                          {status.hardware.cpu_brand}
                        </div>
                      </div>
                      <span className="inline-flex items-center gap-1 text-xs text-zinc-400 shrink-0">
                        {deviceIdentityOpen ? "Hide" : "Show"}
                        {deviceIdentityOpen ? (
                          <ChevronDown className="h-3.5 w-3.5" />
                        ) : (
                          <ChevronRight className="h-3.5 w-3.5" />
                        )}
                      </span>
                    </button>

                    {deviceIdentityOpen && (
                      <div className="px-4 pb-4 pt-3 border-t border-zinc-800/80 space-y-3 text-xs">
                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                          <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/60 border border-zinc-800/80 px-3 py-2">
                            <span className="text-zinc-400 shrink-0">
                              Node ID
                            </span>
                            <button
                              type="button"
                              onClick={() =>
                                handleCopyDeviceField(
                                  "node_id",
                                  localNode.manifest.node_id,
                                )
                              }
                              className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                              title="Copy Node ID"
                            >
                              <span className="truncate">
                                {localNode.manifest.node_id}
                              </span>
                              {copiedDeviceField === "node_id" ? (
                                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                              ) : (
                                <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                              )}
                            </button>
                          </div>

                          <div className="flex items-center justify-between gap-2 rounded-lg bg-zinc-950/60 border border-zinc-800/80 px-3 py-2">
                            <span className="text-zinc-400 shrink-0">
                              LAN Endpoint
                            </span>
                            <button
                              type="button"
                              onClick={() =>
                                handleCopyDeviceField(
                                  "lan",
                                  localNode.primary_lan_endpoint,
                                )
                              }
                              className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                              title="Copy LAN Endpoint"
                            >
                              <span className="truncate">
                                {localNode.primary_lan_endpoint}
                              </span>
                              {copiedDeviceField === "lan" ? (
                                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                              ) : (
                                <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                              )}
                            </button>
                          </div>

                          <div className="sm:col-span-2 flex items-center justify-between gap-2 rounded-lg bg-zinc-950/60 border border-zinc-800/80 px-3 py-2">
                            <span className="text-zinc-400 shrink-0">
                              Mesh Root CA Fingerprint
                            </span>
                            <button
                              type="button"
                              onClick={() =>
                                handleCopyDeviceField(
                                  "ca",
                                  localNode.mesh_fingerprint,
                                )
                              }
                              className="inline-flex items-center gap-1.5 font-mono text-zinc-200 hover:text-violet-300 truncate transition"
                              title="Copy Mesh Root CA Fingerprint"
                            >
                              <span className="truncate">
                                {localNode.mesh_fingerprint}
                              </span>
                              {copiedDeviceField === "ca" ? (
                                <CheckCircle2 className="h-3.5 w-3.5 text-emerald-400 shrink-0" />
                              ) : (
                                <Copy className="h-3 w-3 text-zinc-400 shrink-0" />
                              )}
                            </button>
                          </div>
                        </div>

                        <div className="grid grid-cols-2 sm:grid-cols-4 gap-3 pt-1">
                          <StatMini
                            label="CPU"
                            value={`${status.hardware.cpu_brand} (${status.hardware.cpu_cores} cores)`}
                          />
                          <StatMini
                            label="GPU"
                            value={status.hardware.gpu_name}
                          />
                          <StatMini
                            label="Capabilities"
                            value={localNode.manifest.capabilities.join(", ")}
                          />
                          <StatMini
                            label="Keystore"
                            value={
                              isAndroidHost
                                ? status.android_runtime?.jni_llama_backend ??
                                  keystoreLabel
                                : keystoreLabel
                            }
                          />
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              </section>
            );
          })()}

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
          active={section === "device"}
          onClick={() => setSection("device")}
          icon={
            isAndroidHost ? (
              <Smartphone className="h-4 w-4" />
            ) : (
              <Laptop className="h-4 w-4" />
            )
          }
          label="Device"
          badge={status.share_enabled ? "ON" : undefined}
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
      className={`flex items-center justify-between gap-2 px-3 py-2 rounded-lg text-sm font-medium transition ${
        active
          ? "bg-violet-500/15 text-violet-200 border border-violet-400/25"
          : "text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/60 border border-transparent"
      }`}
    >
      <span className="flex items-center gap-2.5 truncate">
        {icon}
        <span className="truncate">{label}</span>
      </span>
      {badge && (
        <span className="px-1.5 py-0.5 rounded-md bg-violet-500/25 text-[10px] font-mono text-violet-200">
          {badge}
        </span>
      )}
    </button>
  );
}

function ToggleSwitch({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5.5 w-10 shrink-0 items-center rounded-full border transition ${
        checked
          ? "bg-violet-500 border-violet-400"
          : "bg-zinc-800 border-zinc-700"
      }`}
    >
      <span
        className={`inline-block h-4 w-4 transform rounded-full bg-white transition ${
          checked ? "translate-x-5" : "translate-x-0.5"
        }`}
      />
    </button>
  );
}

function StatMini({ label, value }: { label: string; value: string }) {
  return (
    <div className="space-y-1 min-w-0">
      <div className="text-[11px] text-zinc-400">{label}</div>
      <div className="text-xs font-semibold text-zinc-100 truncate font-mono">
        {value}
      </div>
    </div>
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
