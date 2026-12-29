import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  ArrowLeft,
  Bell,
  ChevronDown,
  ChevronFirst,
  ChevronLast,
  ChevronRight,
  Coffee,
  Cpu,
  ExternalLink,
  Globe,
  HardDrive,
  Loader2,
  Monitor,
  Moon,
  Palette,
  RefreshCw,
  RotateCcw,
  Scale,
  ScrollText,
  Send,
  Settings,
  ShieldCheck,
  SlidersHorizontal,
  Sun,
} from "lucide-react";
import {
  copyTextToClipboard,
  fetchStorageBreakdown,
  fetchWebSearchConfig,
  formatBytes,
  getNotificationPreferences,
  getOsNotificationPermission,
  openExternalUrl,
  openOsNotificationSettings,
  requestOsNotificationPermission,
  sendTestNotification,
  updateNotificationPreferences,
  updateWebSearchConfig,
} from "../api";
import type {
  AndroidAcceleratorPreference,
  FoundationStatus,
  GpuOffloadMode,
  InferenceEngineConfig,
  LlamaServerSource,
  ModelsInventorySnapshot,
  NotificationPreferences,
  OsNotificationPermissionDto,
  StorageBreakdown,
  WebSearchConfigStatus,
  WebSearchConfigUpdate,
} from "../types";
import {
  WORKSPACE_LAYOUT_RESET_EVENT,
  type AccentColorPreference,
  type ColorPalettePreference,
  type ResolvedTheme,
  type TextScalePreference,
  type ThemePreference,
} from "../theme";
import { ErrorLogView } from "./ErrorLogView";
import { LicensesView } from "./LicensesView";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { Banner } from "./ui/Banner";
import { CopyButton } from "./ui/CopyableField";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { Switch } from "./ui/Switch";
import { useToast } from "./ui/Toast";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";

type SettingsSectionId =
  | "appearance"
  | "notifications"
  | "storage"
  | "runtime"
  | "web_search"
  | "errors"
  | "licenses"
  | "attributions";

interface SettingsViewProps {
  themePreference: ThemePreference;
  resolvedTheme: ResolvedTheme;
  onChangeTheme: (preference: ThemePreference) => void;
  accentPreference: AccentColorPreference;
  onChangeAccent: (preference: AccentColorPreference) => void;
  palettePreference: ColorPalettePreference;
  onChangePalette: (preference: ColorPalettePreference) => void;
  textScalePreference: TextScalePreference;
  onChangeTextScale: (preference: TextScalePreference) => void;
  reducedMotion: boolean;
  onChangeReducedMotion: (reduced: boolean) => void;
  hexagonify: boolean;
  onChangeHexagonify: (enabled: boolean) => void;
  onResetWorkspaceLayout: () => void;
  status: FoundationStatus;
  inventory?: ModelsInventorySnapshot | null;
  isEngineBusy?: boolean;
  onUpdateEngineConfig?: (
    engine: InferenceEngineConfig,
    llamaServerSource?: LlamaServerSource | null,
  ) => Promise<boolean>;
  initialSection?: SettingsSectionId | null;
  onOpenModelsRuntime?: () => void;
  errorLogCount: number;
  onErrorLogCountChange: (count: number) => void;
  hasMobileNavActivity?: boolean;
  onOpenMobileNav: () => void;
}

const SETTINGS_RAIL_WIDTH_KEY = "symphony.settingsRailWidth";
const SETTINGS_RAIL_OPEN_KEY = "symphony.settingsRailOpen";
const DONATE_URL = "https://buymeacoffee.com/knoir.0";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

function clampRailWidth(width: number, containerWidth?: number): number {
  const maxAllowed =
    containerWidth != null && containerWidth > 0
      ? Math.min(
          RAIL_MAX_WIDTH,
          Math.max(RAIL_MIN_WIDTH, containerWidth - MAIN_COLUMN_MIN_WIDTH),
        )
      : RAIL_MAX_WIDTH;
  return Math.round(Math.min(maxAllowed, Math.max(RAIL_MIN_WIDTH, width)));
}

function readStoredRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(SETTINGS_RAIL_WIDTH_KEY);
    if (raw != null) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed) && parsed > 0) {
        return clampRailWidth(parsed);
      }
    }
  } catch {
    // ignore storage errors
  }
  return RAIL_DEFAULT_WIDTH;
}

function readStoredRailOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(SETTINGS_RAIL_OPEN_KEY);
    if (raw === "false") return false;
  } catch {
    // ignore storage errors
  }
  return true;
}

function formatDuration(secs: number | null): string {
  if (secs == null || secs < 0) return "—";
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function formatMbToGb(mb: number): string {
  return `${(mb / 1024).toFixed(1)} GB`;
}

const THEME_OPTIONS: Array<{
  value: ThemePreference;
  label: string;
  description: string;
  icon: typeof Monitor;
}> = [
  {
    value: "auto",
    label: "Auto",
    description: "Match your operating system appearance automatically.",
    icon: Monitor,
  },
  {
    value: "light",
    label: "Light",
    description: "Bright neutral Zinc surfaces for high-glare environments.",
    icon: Sun,
  },
  {
    value: "dark",
    label: "Dark",
    description: "Default neutral dark Zinc surfaces for low-glare focus.",
    icon: Moon,
  },
];

const ACCENT_OPTIONS: Array<{
  value: AccentColorPreference;
  label: string;
  group: string;
}> = [
  { value: "nightshade", label: "Nightshade", group: "Default" },
  { value: "mono", label: "Mono", group: "Neutral" },
  { value: "slate", label: "Slate", group: "Neutral" },
  { value: "steel", label: "Steel", group: "Cool" },
  { value: "moss", label: "Moss", group: "Cool" },
  { value: "sand", label: "Sand", group: "Warm" },
  { value: "plum", label: "Plum", group: "Warm" },
];

const PALETTE_OPTIONS: Array<{
  value: ColorPalettePreference;
  label: string;
  description: string;
}> = [
  {
    value: "default",
    label: "Default",
    description: "Standard Emerald, Amber, and Rose status colors.",
  },
  {
    value: "rg-safe",
    label: "Red–Green Safe",
    description:
      "Protanopia & Deuteranopia friendly (Sky, Gold, and Vermilion).",
  },
  {
    value: "by-safe",
    label: "Blue–Yellow Safe",
    description: "Tritanopia friendly (Teal, Coral, and Crimson).",
  },
  {
    value: "mono",
    label: "Monochrome",
    description: "Luminance-stepped neutral palette for Achromatopsia.",
  },
];

const TEXT_SCALE_OPTIONS: Array<{
  value: TextScalePreference;
  label: string;
  scaleLabel: string;
  description: string;
  previewClass: string;
}> = [
  {
    value: "small",
    label: "Small",
    scaleLabel: "87.5%",
    description: "Compact density",
    previewClass: "text-[12px]",
  },
  {
    value: "default",
    label: "Default",
    scaleLabel: "100%",
    description: "Standard scale",
    previewClass: "text-[14px]",
  },
  {
    value: "large",
    label: "Large",
    scaleLabel: "112.5%",
    description: "Easier reading",
    previewClass: "text-[16px]",
  },
  {
    value: "xlarge",
    label: "Extra Large",
    scaleLabel: "125%",
    description: "Maximum legibility",
    previewClass: "text-[18px]",
  },
];

const SECTION_META: Record<
  SettingsSectionId,
  { label: string; subtitle: string; icon: typeof Palette }
> = {
  appearance: {
    label: "Appearance",
    subtitle: "Theme, palette, text size, motion & layout",
    icon: Palette,
  },
  notifications: {
    label: "Notifications",
    subtitle: "Per-device OS alerts & categories",
    icon: Bell,
  },
  storage: {
    label: "Storage & Data",
    subtitle: "Local disk usage & state directories",
    icon: HardDrive,
  },
  runtime: {
    label: "Runtime & Hardware",
    subtitle: "Compute profile, ports & diagnostics",
    icon: Cpu,
  },
  web_search: {
    label: "Web Search",
    subtitle: "Optional SearXNG, Brave, GitHub & Stack Exchange keys",
    icon: Globe,
  },
  errors: {
    label: "Error Log",
    subtitle: "Recorded runtime, mesh & UI errors",
    icon: ScrollText,
  },
  licenses: {
    label: "Licenses",
    subtitle: "Symphony MIT & Apache-2.0 licenses",
    icon: ShieldCheck,
  },
  attributions: {
    label: "Attributions",
    subtitle: "Third-party open-source notices",
    icon: Scale,
  },
};

const STORAGE_BAR_CLASSES: Record<string, { bar: string; dot: string }> = {
  models: { bar: "bg-violet-500", dot: "bg-violet-500" },
  bin: { bar: "bg-emerald-500", dot: "bg-emerald-500" },
  attachments: { bar: "bg-amber-400", dot: "bg-amber-400" },
  database: { bar: "bg-zinc-400", dot: "bg-zinc-400" },
  logs: { bar: "bg-zinc-600", dot: "bg-zinc-600" },
};

export function SettingsView({
  themePreference,
  resolvedTheme,
  onChangeTheme,
  accentPreference,
  onChangeAccent,
  palettePreference,
  onChangePalette,
  textScalePreference,
  onChangeTextScale,
  reducedMotion,
  onChangeReducedMotion,
  hexagonify,
  onChangeHexagonify,
  onResetWorkspaceLayout,
  status,
  inventory = null,
  isEngineBusy = false,
  onUpdateEngineConfig,
  initialSection = null,
  onOpenModelsRuntime,
  errorLogCount,
  onErrorLogCountChange,
  hasMobileNavActivity = false,
  onOpenMobileNav,
}: SettingsViewProps) {
  const toast = useToast();
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const [railOpen, setRailOpen] = useState<boolean>(() => readStoredRailOpen());
  const [railWidth, setRailWidth] = useState<number>(() =>
    readStoredRailWidth(),
  );
  const [isResizingRail, setIsResizingRail] = useState(false);
  const railDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
  } | null>(null);

  const [selectedSection, setSelectedSection] = useState<SettingsSectionId>(
    initialSection ?? "appearance",
  );
  const [mobileDetailOpen, setMobileDetailOpen] = useState(
    Boolean(initialSection),
  );
  const isMobileStudioViewport = useMediaQuery("(max-width: 1023px)");

  useEffect(() => {
    if (initialSection) {
      setSelectedSection(initialSection);
      setMobileDetailOpen(true);
    }
  }, [initialSection]);

  const MANAGED_LLAMA_FLAGS = new Set([
    "--model",
    "-m",
    "--host",
    "--port",
    "--parallel",
    "-np",
    "--no-webui",
    "--ctx-size",
    "-c",
    "--mmproj",
  ]);

  const defaultEngineConfig: InferenceEngineConfig = {
    gpu_offload: { mode: "auto" },
    cpu_threads: null,
    flash_attention: "auto",
    speculative_decoding: "auto",
    extra_args: [],
    android_accelerator: "auto",
  };
  const persistedEngine: InferenceEngineConfig =
    inventory?.inference_engine ?? defaultEngineConfig;
  const persistedSource: LlamaServerSource = inventory?.llama_server_source ?? {
    mode: "bundled",
  };
  const persistedExplicitPath =
    persistedSource.mode === "system_preferred"
      ? (persistedSource.explicit_path ?? "")
      : "";
  const persistedBinaryMode: "bundled" | "auto" | "custom" =
    persistedSource.mode === "bundled"
      ? "bundled"
      : persistedExplicitPath.trim()
        ? "custom"
        : "auto";

  const [advancedEngineOpen, setAdvancedEngineOpen] = useState(false);
  const [customBinaryDraft, setCustomBinaryDraft] = useState(
    persistedExplicitPath,
  );
  const [binaryModeDraft, setBinaryModeDraft] = useState<
    "bundled" | "auto" | "custom"
  >(persistedBinaryMode);
  const [customLayersDraft, setCustomLayersDraft] = useState<number>(
    persistedEngine.gpu_offload.mode === "custom"
      ? persistedEngine.gpu_offload.layers
      : 32,
  );
  const [extraArgsDraft, setExtraArgsDraft] = useState(
    persistedEngine.extra_args.join(" "),
  );
  const [engineSaveError, setEngineSaveError] = useState<string | null>(null);

  const [webSearchStatus, setWebSearchStatus] =
    useState<WebSearchConfigStatus | null>(null);
  const [notifPrefs, setNotifPrefs] = useState<NotificationPreferences>({
    enabled: true,
    approvals_and_questions: true,
    agent_turns: true,
    automation_runs: true,
    automation_failures_only: false,
    model_downloads: true,
    mesh_and_runtime_alerts: true,
  });
  const [notifPermission, setNotifPermission] =
    useState<OsNotificationPermissionDto | null>(null);
  const [notifSaving, setNotifSaving] = useState(false);
  const [notifTesting, setNotifTesting] = useState(false);

  const loadNotificationSettings = useCallback(async () => {
    try {
      const [prefs, perm] = await Promise.all([
        getNotificationPreferences(),
        getOsNotificationPermission(),
      ]);
      setNotifPrefs(prefs);
      setNotifPermission(perm);
    } catch {
      // ignore transient load failures
    }
  }, []);

  useEffect(() => {
    void loadNotificationSettings();
  }, [loadNotificationSettings]);

  const handlePatchNotifPrefs = useCallback(
    async (patch: Partial<NotificationPreferences>) => {
      const next: NotificationPreferences = { ...notifPrefs, ...patch };
      setNotifPrefs(next);
      setNotifSaving(true);
      try {
        const saved = await updateNotificationPreferences(next);
        setNotifPrefs(saved);
      } catch (err) {
        toast.error(
          err instanceof Error
            ? err.message
            : "Failed to save notification preferences.",
        );
        void loadNotificationSettings();
      } finally {
        setNotifSaving(false);
      }
    },
    [loadNotificationSettings, notifPrefs, toast],
  );

  const handleRequestOsNotifPermission = useCallback(async () => {
    try {
      const res = await requestOsNotificationPermission();
      setNotifPermission(res);
      if (res.status === "granted") {
        toast.success("OS notification permission granted.");
      }
    } catch (err) {
      toast.error(
        err instanceof Error
          ? err.message
          : "Failed to request notification permission.",
      );
    }
  }, [toast]);

  const handleOpenOsNotifSettings = useCallback(async () => {
    try {
      await openOsNotificationSettings();
    } catch (err) {
      toast.error(
        err instanceof Error
          ? err.message
          : "Unable to open system notification settings.",
      );
    }
  }, [toast]);

  const handleSendTestNotification = useCallback(async () => {
    setNotifTesting(true);
    try {
      await sendTestNotification();
      toast.success("Test notification sent to Inbox and OS notification center.");
    } catch (err) {
      toast.error(
        err instanceof Error
          ? err.message
          : "Failed to send test notification.",
      );
    } finally {
      setNotifTesting(false);
    }
  }, [toast]);
  const [webSearchLoading, setWebSearchLoading] = useState(false);
  const [webSearchSaving, setWebSearchSaving] = useState(false);
  const [webSearchError, setWebSearchError] = useState<string | null>(null);
  const [searxngDraft, setSearxngDraft] = useState("");
  const [braveDraft, setBraveDraft] = useState("");
  const [githubDraft, setGithubDraft] = useState("");
  const [stackExchangeDraft, setStackExchangeDraft] = useState("");

  const loadWebSearchConfig = useCallback(async () => {
    setWebSearchLoading(true);
    setWebSearchError(null);
    try {
      const data = await fetchWebSearchConfig();
      setWebSearchStatus(data);
      setSearxngDraft(data.searxng_url ?? "");
    } catch (err) {
      setWebSearchError(String(err));
    } finally {
      setWebSearchLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadWebSearchConfig();
  }, [loadWebSearchConfig]);

  const handleSaveWebSearch = useCallback(
    async (override?: WebSearchConfigUpdate) => {
      setWebSearchSaving(true);
      setWebSearchError(null);
      try {
        const payload: WebSearchConfigUpdate = override ?? {
          searxng_url: searxngDraft.trim(),
          ...(braveDraft.trim() ? { brave_api_key: braveDraft.trim() } : {}),
          ...(githubDraft.trim() ? { github_token: githubDraft.trim() } : {}),
          ...(stackExchangeDraft.trim()
            ? { stackexchange_key: stackExchangeDraft.trim() }
            : {}),
        };
        const updated = await updateWebSearchConfig(payload);
        setWebSearchStatus(updated);
        setSearxngDraft(updated.searxng_url ?? "");
        if (!override) {
          setBraveDraft("");
          setGithubDraft("");
          setStackExchangeDraft("");
        }
        toast.success("Web search settings saved.");
      } catch (err) {
        const msg = String(err);
        setWebSearchError(msg);
        toast.error(msg);
      } finally {
        setWebSearchSaving(false);
      }
    },
    [braveDraft, githubDraft, searxngDraft, stackExchangeDraft, toast],
  );

  useEffect(() => {
    setCustomBinaryDraft(persistedExplicitPath);
    setBinaryModeDraft(persistedBinaryMode);
  }, [persistedExplicitPath, persistedBinaryMode]);

  useEffect(() => {
    if (persistedEngine.gpu_offload.mode === "custom") {
      setCustomLayersDraft(persistedEngine.gpu_offload.layers);
    }
  }, [persistedEngine.gpu_offload]);

  useEffect(() => {
    setExtraArgsDraft(persistedEngine.extra_args.join(" "));
  }, [persistedEngine.extra_args]);

  useAndroidBackHandler(
    isMobileStudioViewport && mobileDetailOpen,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  const [confirmResetLayout, setConfirmResetLayout] = useState(false);
  const [storage, setStorage] = useState<StorageBreakdown | null>(null);
  const [storageLoading, setStorageLoading] = useState(false);
  const [storageError, setStorageError] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    try {
      window.localStorage.setItem(SETTINGS_RAIL_OPEN_KEY, String(railOpen));
    } catch {
      // ignore storage errors
    }
  }, [railOpen]);

  const persistRailWidth = useCallback((width: number) => {
    try {
      window.localStorage.setItem(SETTINGS_RAIL_WIDTH_KEY, String(width));
    } catch {
      // ignore storage errors
    }
  }, []);

  useEffect(() => {
    function handleLayoutReset() {
      setRailOpen(true);
      setRailWidth(RAIL_DEFAULT_WIDTH);
    }
    window.addEventListener(WORKSPACE_LAYOUT_RESET_EVENT, handleLayoutReset);
    return () =>
      window.removeEventListener(
        WORKSPACE_LAYOUT_RESET_EVENT,
        handleLayoutReset,
      );
  }, []);

  useEffect(() => {
    function handleResize() {
      const containerWidth = splitContainerRef.current?.clientWidth;
      if (!containerWidth) return;
      setRailWidth((prev) => clampRailWidth(prev, containerWidth));
    }
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, []);

  const handleRailPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    railDragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startWidth: railWidth,
    };
    setIsResizingRail(true);
  };

  const handleRailPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = railDragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const containerWidth = splitContainerRef.current?.clientWidth;
    const nextWidth = clampRailWidth(
      drag.startWidth + (e.clientX - drag.startX),
      containerWidth,
    );
    setRailWidth(nextWidth);
  };

  const finishRailDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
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
  };

  const handleRailKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const containerWidth = splitContainerRef.current?.clientWidth;
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      const next = clampRailWidth(
        railWidth - RAIL_KEYBOARD_STEP,
        containerWidth,
      );
      setRailWidth(next);
      persistRailWidth(next);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      const next = clampRailWidth(
        railWidth + RAIL_KEYBOARD_STEP,
        containerWidth,
      );
      setRailWidth(next);
      persistRailWidth(next);
    } else if (e.key === "Home" || e.key === "0") {
      e.preventDefault();
      const next = clampRailWidth(RAIL_DEFAULT_WIDTH, containerWidth);
      setRailWidth(next);
      persistRailWidth(next);
    }
  };

  const loadStorage = useCallback(async () => {
    setStorageLoading(true);
    setStorageError(null);
    try {
      const result = await fetchStorageBreakdown();
      setStorage(result);
    } catch (err) {
      setStorageError(`Failed to inspect local storage: ${String(err)}`);
    } finally {
      setStorageLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadStorage();
  }, [loadStorage]);

  const handleCopyValue = useCallback(
    async (key: string, value: string, toastMessage?: string) => {
      const ok = await copyTextToClipboard(value);
      if (!ok) {
        toast.error("Clipboard access is unavailable in this environment.");
        return;
      }
      setCopiedKey(key);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedKey(null);
      }, 1800);
      if (toastMessage) {
        toast.success(toastMessage);
      }
    },
    [toast],
  );

  const handleCopyDiagnostics = useCallback(() => {
    const hw = status.hardware;
    const lines = [
      "Symphony Diagnostic Snapshot",
      `Version: Symphony v0.1`,
      `Device: ${status.display_name} (${status.node_id})`,
      `Platform: ${hw.os}/${hw.arch} (${hw.platform})`,
      `CPU: ${hw.cpu_brand} (${hw.cpu_cores} cores)`,
      `GPU: ${hw.gpu_name}`,
      `Memory: ${formatMbToGb(hw.total_ram_mb)} total / ${formatMbToGb(hw.usable_mem_mb)} usable${hw.discrete_vram_mb ? ` / ${formatMbToGb(hw.discrete_vram_mb)} VRAM` : ""}`,
      `Inference Backend: ${hw.recommended_backend} (tier: ${hw.recommended_tier})`,
      `Runtime: In-Process (:${status.daemon_port}), Mesh :${status.mesh_port} (mTLS 1.3)`,
      `Uptime: ${formatDuration(status.daemon_uptime_secs)}`,
      `Secret Storage: ${status.secret_backend}`,
      `SQLite: ${status.sqlite_journal_mode} (${status.db_path})`,
      `Error Log Entries: ${errorLogCount}`,
    ];
    void handleCopyValue(
      "diagnostics",
      lines.join("\n"),
      "Copied diagnostic snapshot",
    );
  }, [status, errorLogCount, handleCopyValue]);

  const handleSelectSection = (id: SettingsSectionId, isMobile: boolean) => {
    setSelectedSection(id);
    if (isMobile) {
      setMobileDetailOpen(true);
    }
    if (id === "storage" && !storage && !storageLoading) {
      void loadStorage();
    }
  };

  const handleOpenDonate = useCallback(async () => {
    try {
      await openExternalUrl(DONATE_URL);
    } catch (err) {
      toast.error(`Unable to open browser: ${String(err)}`);
    }
  }, [toast]);

  const renderRailContent = (isMobile: boolean) => {
    const groups: Array<{
      eyebrow: string;
      items: SettingsSectionId[];
    }> = [
      { eyebrow: "Preferences", items: ["appearance", "notifications"] },
      { eyebrow: "System", items: ["storage", "runtime", "web_search", "errors"] },
      { eyebrow: "About", items: ["licenses", "attributions"] },
    ];

    const renderBadge = (id: SettingsSectionId) => {
      switch (id) {
        case "appearance":
          return (
            <span className="text-[0.6875rem] font-mono text-zinc-400 shrink-0">
              {resolvedTheme === "dark" ? "Dark" : "Light"}
            </span>
          );
        case "notifications":
          return (
            <span className="text-[0.6875rem] font-mono text-zinc-400 shrink-0">
              {notifPrefs.enabled ? "On" : "Off"}
            </span>
          );
        case "storage":
          return (
            <span className="text-[0.6875rem] font-mono text-zinc-400 shrink-0">
              {storage ? formatBytes(storage.total_bytes) : "—"}
            </span>
          );
        case "runtime":
          return (
            <span className="text-[0.6875rem] font-mono text-zinc-400 uppercase shrink-0">
              {status.hardware.recommended_backend}
            </span>
          );
        case "web_search": {
          const configuredCount = webSearchStatus
            ? [
                Boolean(webSearchStatus.searxng_url),
                webSearchStatus.brave_api_key_set,
                webSearchStatus.github_token_set,
                webSearchStatus.stackexchange_key_set,
              ].filter(Boolean).length
            : 0;
          return configuredCount > 0 ? (
            <span className="text-[0.6875rem] font-mono text-emerald-300 shrink-0">
              {configuredCount} set
            </span>
          ) : (
            <span className="text-[0.6875rem] font-mono text-zinc-500 shrink-0">
              Free
            </span>
          );
        }
        case "errors":
          return (
            <span
              className={`inline-flex items-center px-1.5 py-0.5 rounded-full text-[0.6875rem] font-mono font-medium border shrink-0 ${
                errorLogCount > 0
                  ? "border-rose-500/35 bg-rose-500/15 text-rose-200"
                  : "border-zinc-800 bg-zinc-950/70 text-zinc-400"
              }`}
            >
              {errorLogCount}
            </span>
          );
        case "licenses":
        case "attributions":
          return null;
      }
    };

    return (
      <>
        <div
          className={`${isMobile ? "px-3 py-3" : "p-3"} flex-1 min-h-0 overflow-y-auto space-y-4`}
        >
          {groups.map((group) => (
            <div key={group.eyebrow} className="space-y-1">
              <div className="px-2.5 pb-1 text-[0.6875rem] font-medium uppercase tracking-wider text-zinc-500">
                {group.eyebrow}
              </div>
              {group.items.map((id) => {
                const meta = SECTION_META[id];
                const Icon = meta.icon;
                const active = selectedSection === id;
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => handleSelectSection(id, isMobile)}
                    className={`w-full flex items-center justify-between gap-2 px-2.5 py-2 rounded-lg text-left transition ${
                      active && !isMobile
                        ? "bg-violet-500/15 text-violet-100 border border-violet-400/35"
                        : "border border-transparent text-zinc-300 hover:bg-zinc-800/60 hover:text-zinc-100"
                    }`}
                  >
                    <div className="flex items-center gap-2.5 min-w-0">
                      <Icon
                        className={`h-4 w-4 shrink-0 ${
                          active && !isMobile
                            ? "text-violet-300"
                            : "text-zinc-400"
                        }`}
                        aria-hidden="true"
                      />
                      <div className="min-w-0">
                        <div className="text-xs font-medium truncate">
                          {meta.label}
                        </div>
                        {isMobile && (
                          <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                            {meta.subtitle}
                          </div>
                        )}
                      </div>
                    </div>
                    <div className="flex items-center gap-1.5 shrink-0">
                      {renderBadge(id)}
                      {isMobile && (
                        <ChevronRight
                          className="h-3.5 w-3.5 text-zinc-500"
                          aria-hidden="true"
                        />
                      )}
                    </div>
                  </button>
                );
              })}
            </div>
          ))}
        </div>

        <div
          className={`shrink-0 border-t border-zinc-800/80 ${
            isMobile ? "px-3 pt-3 safe-bottom" : "p-3"
          }`}
        >
          <button
            type="button"
            onClick={() => void handleOpenDonate()}
            title="Support Symphony on Buy Me a Coffee (buymeacoffee.com/knoir.0)"
            className="w-full min-h-10 flex items-center justify-between gap-2.5 px-3 py-2 rounded-xl border border-zinc-800 bg-zinc-950/70 hover:border-violet-500/50 hover:bg-violet-500/10 text-left transition group"
          >
            <div className="flex items-center gap-2.5 min-w-0">
              <div className="h-7 w-7 rounded-lg bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
                <Coffee className="h-3.5 w-3.5" aria-hidden="true" />
              </div>
              <div className="min-w-0">
                <div className="text-xs font-medium text-zinc-100 group-hover:text-violet-100 truncate">
                  Buy Me a Coffee
                </div>
                <div className="text-[0.6875rem] text-zinc-400 truncate">
                  Support Symphony
                </div>
              </div>
            </div>
            <ExternalLink
              className="h-3.5 w-3.5 text-zinc-500 group-hover:text-violet-300 shrink-0 transition"
              aria-hidden="true"
            />
          </button>
        </div>
      </>
    );
  };

  const renderAppearancePane = () => (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* Appearance Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-start gap-3">
            <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
              <Palette className="h-4 w-4" aria-hidden="true" />
            </div>
            <div>
              <h3 className="text-sm font-semibold text-zinc-100">
                Appearance
              </h3>
              <p className="text-xs text-zinc-400 mt-0.5">
                Choose how Symphony looks on this device. Defaults to Dark.
              </p>
            </div>
          </div>

          <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                resolvedTheme === "dark" ? "bg-violet-400" : "bg-amber-400"
              }`}
            />
            Active: {resolvedTheme === "dark" ? "Dark" : "Light"}
            {themePreference === "auto" ? " (System)" : ""}
          </span>
        </div>

        {/* Auto / Light / Dark Radio Cards */}
        <div
          role="radiogroup"
          aria-label="Theme mode"
          className="grid grid-cols-1 sm:grid-cols-3 gap-2.5"
        >
          {THEME_OPTIONS.map((option) => {
            const Icon = option.icon;
            const active = themePreference === option.value;
            return (
              <button
                key={option.value}
                type="button"
                role="radio"
                aria-checked={active}
                onClick={() => onChangeTheme(option.value)}
                className={`group text-left rounded-xl border p-3.5 transition ${
                  active
                    ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                    : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <Icon
                      aria-hidden="true"
                      className={`h-4 w-4 ${
                        active
                          ? "text-violet-300"
                          : "text-zinc-400 group-hover:text-zinc-200"
                      }`}
                    />
                    <span
                      className={`text-sm font-medium ${
                        active ? "text-violet-100" : "text-zinc-200"
                      }`}
                    >
                      {option.label}
                    </span>
                  </div>
                  <span
                    className={`h-4 w-4 rounded-full border flex items-center justify-center ${
                      active
                        ? "border-violet-400 bg-violet-600"
                        : "border-zinc-700 bg-zinc-900"
                    }`}
                  >
                    {active && (
                      <span className="h-1.5 w-1.5 rounded-full bg-white" />
                    )}
                  </span>
                </div>
                <p className="text-xs text-zinc-400 mt-2 leading-relaxed">
                  {option.description}
                </p>
              </button>
            );
          })}
        </div>

        {/* Accent Color Selector */}
        <div className="pt-3 border-t border-zinc-800/80 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h4 className="text-xs font-semibold text-zinc-200">
                Accent Color
              </h4>
              <p className="text-xs text-zinc-400 mt-0.5">
                {palettePreference === "mono"
                  ? "Overridden while the Monochrome accessibility palette is active."
                  : "Customize interactive highlights while keeping semantic status colors intact."}
              </p>
            </div>
            <span className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
              <span
                className="h-1.5 w-1.5 rounded-full bg-violet-500"
                aria-hidden="true"
              />
              {ACCENT_OPTIONS.find((a) => a.value === accentPreference)
                ?.label ?? "Nightshade"}
            </span>
          </div>

          <div
            role="radiogroup"
            aria-label="Accent color"
            className="grid grid-cols-2 sm:grid-cols-7 gap-2"
          >
            {ACCENT_OPTIONS.map((option) => {
              const active = accentPreference === option.value;
              const overridden = palettePreference === "mono";
              return (
                <button
                  key={option.value}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => onChangeAccent(option.value)}
                  className={`group rounded-xl border p-2 text-left transition flex flex-col gap-1.5 min-w-0 ${
                    overridden ? "opacity-60" : ""
                  } ${
                    active
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                  }`}
                >
                  <div
                    data-accent={option.value}
                    className="accent-preview h-7 w-full rounded-lg flex overflow-hidden border border-zinc-800/80"
                    aria-hidden="true"
                  >
                    <span className="flex-1 bg-violet-600" />
                    <span className="flex-1 bg-violet-500" />
                    <span className="w-3 bg-violet-400" />
                  </div>
                  <div className="min-w-0">
                    <div
                      className={`text-xs font-medium truncate ${
                        active
                          ? "text-violet-100"
                          : "text-zinc-200 group-hover:text-zinc-100"
                      }`}
                    >
                      {option.label}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 truncate">
                      {option.group}
                    </div>
                  </div>
                </button>
              );
            })}
          </div>
        </div>

        {/* Color Palette Accessibility Selector */}
        <div className="pt-3 border-t border-zinc-800/80 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h4 className="text-xs font-semibold text-zinc-200">
                Color Palette
              </h4>
              <p className="text-xs text-zinc-400 mt-0.5">
                Remap status colors for color vision accessibility across Dark
                and Light modes.
              </p>
            </div>
            <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
              {PALETTE_OPTIONS.find((p) => p.value === palettePreference)
                ?.label ?? "Default"}
            </span>
          </div>

          <div
            role="radiogroup"
            aria-label="Color palette"
            className="grid grid-cols-1 sm:grid-cols-2 gap-2.5"
          >
            {PALETTE_OPTIONS.map((option) => {
              const active = palettePreference === option.value;
              return (
                <button
                  key={option.value}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => onChangePalette(option.value)}
                  className={`group text-left rounded-xl border p-3.5 transition ${
                    active
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <span
                        className={`text-sm font-medium truncate ${
                          active ? "text-violet-100" : "text-zinc-200"
                        }`}
                      >
                        {option.label}
                      </span>
                      <span
                        data-palette={option.value}
                        className="palette-preview inline-flex items-center gap-1 shrink-0"
                        aria-hidden="true"
                      >
                        <StatusDot
                          tone="emerald"
                          size="sm"
                          className="text-emerald-500"
                        />
                        <StatusDot
                          tone="amber"
                          size="sm"
                          className="text-amber-500"
                        />
                        <StatusDot
                          tone="rose"
                          size="sm"
                          className="text-rose-500"
                        />
                      </span>
                    </div>
                    <span
                      className={`h-4 w-4 rounded-full border flex items-center justify-center shrink-0 ${
                        active
                          ? "border-violet-400 bg-violet-600"
                          : "border-zinc-700 bg-zinc-900"
                      }`}
                    >
                      {active && (
                        <span className="h-1.5 w-1.5 rounded-full bg-white" />
                      )}
                    </span>
                  </div>
                  <p className="text-xs text-zinc-400 mt-1.5 leading-relaxed">
                    {option.description}
                  </p>
                </button>
              );
            })}
          </div>
        </div>

        {/* Text Size Accessibility Selector */}
        <div className="pt-3 border-t border-zinc-800/80 space-y-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h4 className="text-xs font-semibold text-zinc-200">Text Size</h4>
              <p className="text-xs text-zinc-400 mt-0.5">
                Adjust interface text and control scale across all views.
              </p>
            </div>
            <span className="inline-flex items-center px-2.5 py-0.5 rounded-full text-[0.6875rem] font-medium border border-zinc-800 bg-zinc-950/70 text-zinc-300">
              {TEXT_SCALE_OPTIONS.find((t) => t.value === textScalePreference)
                ?.label ?? "Default"}{" "}
              (
              {TEXT_SCALE_OPTIONS.find((t) => t.value === textScalePreference)
                ?.scaleLabel ?? "100%"}
              )
            </span>
          </div>

          <div
            role="radiogroup"
            aria-label="Text size"
            className="grid grid-cols-2 sm:grid-cols-4 gap-2.5"
          >
            {TEXT_SCALE_OPTIONS.map((option) => {
              const active = textScalePreference === option.value;
              return (
                <button
                  key={option.value}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => onChangeTextScale(option.value)}
                  className={`group text-left rounded-xl border p-3 transition flex flex-col justify-between gap-1.5 ${
                    active
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span
                      aria-hidden="true"
                      className={`font-semibold leading-none ${option.previewClass} ${
                        active ? "text-violet-200" : "text-zinc-300"
                      }`}
                    >
                      Aa
                    </span>
                    <span
                      className={`h-4 w-4 rounded-full border flex items-center justify-center shrink-0 ${
                        active
                          ? "border-violet-400 bg-violet-600"
                          : "border-zinc-700 bg-zinc-900"
                      }`}
                    >
                      {active && (
                        <span className="h-1.5 w-1.5 rounded-full bg-white" />
                      )}
                    </span>
                  </div>
                  <div>
                    <div
                      className={`text-sm font-medium ${
                        active ? "text-violet-100" : "text-zinc-200"
                      }`}
                    >
                      {option.label}
                    </div>
                    <p className="text-[0.6875rem] text-zinc-400 mt-0.5 leading-snug">
                      {option.scaleLabel} · {option.description}
                    </p>
                  </div>
                </button>
              );
            })}
          </div>
        </div>

        {/* Palette Swatches */}
        <div className="pt-3 border-t border-zinc-800/80 flex flex-wrap items-center justify-between gap-3 text-xs">
          <span className="text-zinc-400">Active palette tokens</span>
          <div className="flex flex-wrap items-center gap-2">
            <span className="hex-badge inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-950 text-zinc-300">
              <span className="h-2.5 w-2.5 rounded-full bg-zinc-950 border border-zinc-600" />
              Surface
            </span>
            <span className="hex-badge inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot tone="violet" size="md" className="text-violet-500" />
              Accent
            </span>
            <span className="hex-badge inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot
                tone="emerald"
                size="md"
                className="text-emerald-500"
              />
              Success
            </span>
            <span className="hex-badge inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot tone="amber" size="md" className="text-amber-500" />
              Warning
            </span>
            <span className="hex-badge inline-flex items-center gap-1.5 px-2 py-1 rounded-lg border border-zinc-800 bg-zinc-900 text-zinc-300">
              <StatusDot tone="rose" size="md" className="text-rose-500" />
              Error
            </span>
          </div>
        </div>
      </div>

      {/* Motion & Workspace Layout Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="p-5 flex items-center justify-between gap-4">
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-zinc-100">
              Reduced Motion
            </h3>
            <p className="text-xs text-zinc-400 mt-0.5">
              Disable pulsing status dots, sidebar animations, and progress
              transitions across all views.
            </p>
          </div>
          <Switch
            checked={reducedMotion}
            onChange={onChangeReducedMotion}
            label="Reduced Motion"
          />
        </div>

        <div className="p-5 flex items-center justify-between gap-4">
          <div className="min-w-0">
            <h3 className="text-sm font-semibold text-zinc-100">Hexagonify</h3>
            <p className="text-xs text-zinc-400 mt-0.5">
              Hexagons are the bestagons. Transform rounded controls into crisp
              hexagons.
            </p>
          </div>
          <Switch
            checked={hexagonify}
            onChange={onChangeHexagonify}
            label="Hexagonify"
          />
        </div>

        <div className="p-5 space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0">
              <h3 className="text-sm font-semibold text-zinc-100">
                Workspace Panel Layout
              </h3>
              <p className="text-xs text-zinc-400 mt-0.5">
                Restore the navigation sidebar and all studio rail widths and
                open states back to defaults.
              </p>
            </div>
            {!confirmResetLayout && (
              <button
                type="button"
                onClick={() => setConfirmResetLayout(true)}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition shrink-0"
              >
                <RotateCcw className="h-3.5 w-3.5" aria-hidden="true" />
                Reset Layout
              </button>
            )}
          </div>

          {confirmResetLayout && (
            <InlineConfirm
              variant="bar"
              prompt="Reset sidebar and all studio rail widths/open states to defaults?"
              confirmLabel="Reset Layout"
              onConfirm={() => {
                onResetWorkspaceLayout();
                setConfirmResetLayout(false);
                toast.success(
                  "Sidebar and studio rail layouts restored to defaults.",
                );
              }}
              onCancel={() => setConfirmResetLayout(false)}
            />
          )}
        </div>
      </div>
    </section>
  );

  const renderNotificationsPane = () => {
    const permStatus = notifPermission?.status ?? "not_determined";
    const permTone: "emerald" | "amber" | "rose" | "neutral" =
      permStatus === "granted"
        ? "emerald"
        : permStatus === "denied"
          ? "rose"
          : permStatus === "unsupported_unbundled"
            ? "neutral"
            : "amber";
    const permLabel =
      permStatus === "granted"
        ? "Allowed"
        : permStatus === "denied"
          ? "Blocked"
          : permStatus === "unsupported_unbundled"
            ? "Dev Mode"
            : "Not Granted";

    const categoryRows: Array<{
      key: keyof Pick<
        NotificationPreferences,
        | "approvals_and_questions"
        | "agent_turns"
        | "automation_runs"
        | "model_downloads"
        | "mesh_and_runtime_alerts"
      >;
      title: string;
      description: string;
    }> = [
      {
        key: "approvals_and_questions",
        title: "Permission Approvals & Questions",
        description:
          "High-priority OS alerts when an agent pauses for approval (with Approve Once, Allow for Session & Deny actions) or asks a clarifying question.",
      },
      {
        key: "agent_turns",
        title: "Agent Turns (Background Chat)",
        description:
          "Notify when an assistant reply finishes or errors while Symphony is unfocused.",
      },
      {
        key: "automation_runs",
        title: "Automation Runs",
        description:
          "Notify when scheduled automations complete or encounter an error.",
      },
      {
        key: "model_downloads",
        title: "Model Downloads",
        description:
          "Notify when local or LAN peer model downloads finish SHA-256 verification or fail.",
      },
      {
        key: "mesh_and_runtime_alerts",
        title: "Mesh & Runtime Alerts",
        description:
          "Notify on critical runtime failures or disrupted peer disconnects during active work (debounced).",
      },
    ];

    return (
      <section className="mx-auto w-full max-w-3xl space-y-4">
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex items-start gap-3 min-w-0">
              <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-400/35 flex items-center justify-center text-violet-300 shrink-0">
                <Bell className="h-4 w-4" aria-hidden="true" />
              </div>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="text-sm font-semibold text-zinc-100">
                    This Device’s Notifications
                  </h3>
                  <StatusPill tone={permTone}>OS: {permLabel}</StatusPill>
                </div>
                <p className="text-xs text-zinc-400 mt-0.5 leading-relaxed">
                  Per-device OS alert preferences. When Symphony is focused,
                  alerts stay quiet as in-app toasts and Inbox badges.
                </p>
              </div>
            </div>
            <Switch
              checked={notifPrefs.enabled}
              disabled={notifSaving}
              onChange={(checked) =>
                void handlePatchNotifPrefs({ enabled: checked })
              }
              label="Enable OS notifications on this device"
            />
          </div>

          {notifPermission?.note && (
            <Banner
              variant={permStatus === "denied" ? "warning" : "warning"}
              message={notifPermission.note}
            />
          )}

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={notifTesting}
              onClick={() => void handleSendTestNotification()}
              className="inline-flex items-center gap-1.5 bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium min-h-10 px-4 py-2 rounded-full transition"
            >
              {notifTesting ? (
                <Loader2
                  className="h-3.5 w-3.5 animate-spin"
                  aria-hidden="true"
                />
              ) : (
                <Send className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              Send Test Notification
            </button>

            {notifPermission?.can_request && (
              <button
                type="button"
                onClick={() => void handleRequestOsNotifPermission()}
                className="inline-flex items-center gap-1.5 border border-violet-400/35 bg-violet-500/15 hover:bg-violet-500/25 text-violet-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
              >
                Grant Permission
              </button>
            )}

            {notifPermission?.can_open_settings && (
              <button
                type="button"
                onClick={() => void handleOpenOsNotifSettings()}
                className="inline-flex items-center gap-1.5 border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
              >
                Open System Settings
              </button>
            )}
          </div>
        </div>

        <div
          className={`rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden transition-opacity ${
            notifPrefs.enabled ? "" : "opacity-55"
          }`}
        >
          <div className="px-4 py-3 text-xs font-semibold text-zinc-200">
            Alert Categories
          </div>
          {categoryRows.map((item) => {
            const checked = notifPrefs.enabled && notifPrefs[item.key];
            return (
              <div
                key={item.key}
                className="p-4 flex items-start justify-between gap-4"
              >
                <div className="min-w-0 space-y-2">
                  <div>
                    <div className="text-xs font-semibold text-zinc-200">
                      {item.title}
                    </div>
                    <p className="text-xs text-zinc-400 mt-0.5 leading-relaxed">
                      {item.description}
                    </p>
                  </div>
                  {item.key === "automation_runs" &&
                    notifPrefs.enabled &&
                    notifPrefs.automation_runs && (
                      <div className="inline-block">
                        <SegmentedControl
                          size="sm"
                          ariaLabel="Automation notification filter"
                          value={
                            notifPrefs.automation_failures_only
                              ? "failures"
                              : "all"
                          }
                          onChange={(val) =>
                            void handlePatchNotifPrefs({
                              automation_failures_only: val === "failures",
                            })
                          }
                          options={[
                            { value: "all", label: "Completed & Failed" },
                            { value: "failures", label: "Failures Only" },
                          ]}
                        />
                      </div>
                    )}
                </div>
                <div className="pt-0.5">
                  <Switch
                    checked={checked}
                    disabled={!notifPrefs.enabled || notifSaving}
                    onChange={(next) =>
                      void handlePatchNotifPrefs({ [item.key]: next })
                    }
                    label={item.title}
                  />
                </div>
              </div>
            );
          })}
        </div>

        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-2 text-xs text-zinc-400">
          <div className="font-semibold text-zinc-200">
            Multi-Device & Focus Rules
          </div>
          <ul className="list-disc pl-4 space-y-1 leading-relaxed">
            <li>
              <span className="text-zinc-200 font-medium">
                Focused window suppression:
              </span>{" "}
              OS banners only appear when Symphony is unfocused or minimized;
              focused sessions use in-app toasts and the Inbox badge.
            </li>
            <li>
              <span className="text-zinc-200 font-medium">
                Cross-device auto-dismiss:
              </span>{" "}
              Reading a thread or resolving an approval on any paired device
              clears the delivered OS alert on this device automatically.
            </li>
          </ul>
        </div>
      </section>
    );
  };

  const renderStoragePane = () => {
    const totalBytes = storage?.total_bytes ?? 0;
    const categories = storage?.categories ?? [];

    return (
      <section className="mx-auto w-full max-w-3xl space-y-4">
        {storageError && (
          <Banner
            variant="error"
            message={storageError}
            onDismiss={() => setStorageError(null)}
          />
        )}

        {/* Hero Footprint Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <div className="text-xs text-zinc-400">Local Footprint</div>
              <h3 className="text-base md:text-lg font-semibold tracking-tight font-mono text-zinc-100 mt-0.5">
                {storage ? formatBytes(totalBytes) : storageLoading ? "Scanning…" : "—"}
              </h3>
              <p className="text-xs text-zinc-400 mt-0.5">
                Stored locally on this device · SQLite{" "}
                <span className="font-mono text-zinc-300">
                  {storage?.sqlite_journal_mode ?? status.sqlite_journal_mode}
                </span>
              </p>
            </div>

            <button
              type="button"
              onClick={() => void loadStorage()}
              disabled={storageLoading}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition shrink-0"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${storageLoading ? "animate-spin" : ""}`}
                aria-hidden="true"
              />
              Refresh
            </button>
          </div>

          {/* Segmented Disk Usage Bar */}
          <div className="h-2.5 w-full rounded-full border border-zinc-800 bg-zinc-950 overflow-hidden flex gap-0.5 p-0.5">
            {totalBytes > 0 ? (
              categories
                .filter((cat) => cat.bytes > 0)
                .map((cat) => {
                  const pct = Math.max(2, (cat.bytes / totalBytes) * 100);
                  const style =
                    STORAGE_BAR_CLASSES[cat.id] ?? STORAGE_BAR_CLASSES.logs;
                  return (
                    <div
                      key={cat.id}
                      style={{ width: `${pct}%` }}
                      title={`${cat.label}: ${formatBytes(cat.bytes)}`}
                      className={`h-full first:rounded-l-full last:rounded-r-full ${style.bar}`}
                    />
                  );
                })
            ) : (
              <div className="h-full w-full rounded-full bg-zinc-800/60" />
            )}
          </div>

          <div className="flex flex-wrap gap-x-4 gap-y-1.5 text-[0.6875rem] text-zinc-400">
            {categories.map((cat) => {
              const style =
                STORAGE_BAR_CLASSES[cat.id] ?? STORAGE_BAR_CLASSES.logs;
              return (
                <span
                  key={cat.id}
                  className="inline-flex items-center gap-1.5"
                >
                  <span className={`h-2 w-2 rounded-full ${style.dot}`} />
                  <span>{cat.label}</span>
                  <span className="font-mono text-zinc-300">
                    {formatBytes(cat.bytes)}
                  </span>
                </span>
              );
            })}
          </div>
        </div>

        {/* Category Breakdown Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
          <div className="px-4 py-3 flex items-center justify-between gap-2">
            <span className="text-xs font-semibold text-zinc-100">
              Directories &amp; State
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-500">
              {categories.length} locations
            </span>
          </div>

          {categories.map((cat) => (
            <div
              key={cat.id}
              className="p-4 flex flex-wrap items-center justify-between gap-3"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-xs font-medium text-zinc-100">
                    {cat.label}
                  </span>
                  <span className="text-[0.6875rem] font-mono text-zinc-500">
                    {cat.file_count} {cat.file_count === 1 ? "file" : "files"}
                  </span>
                </div>
                <div className="text-[0.6875rem] font-mono text-zinc-400 truncate mt-0.5">
                  {cat.path}
                </div>
              </div>
              <div className="flex items-center gap-2.5 shrink-0">
                <span className="text-xs font-mono text-zinc-200 tabular-nums">
                  {formatBytes(cat.bytes)}
                </span>
                <CopyButton
                  copied={copiedKey === `storage-${cat.id}`}
                  onCopy={() =>
                    void handleCopyValue(
                      `storage-${cat.id}`,
                      cat.path,
                      `Copied ${cat.label} path`,
                    )
                  }
                  label="Copy"
                  copiedLabel="Copied"
                  title={`Copy ${cat.label} path`}
                />
              </div>
            </div>
          ))}
        </div>
      </section>
    );
  };

  const renderRuntimePane = () => {
    const hw = status.hardware;
    const isAndroid = hw.platform === "android";
    const parsedExtraTokens = extraArgsDraft
      .trim()
      .split(/\s+/)
      .filter(Boolean);
    const blockedExtraFlags = Array.from(
      new Set(
        parsedExtraTokens
          .map((tok) => tok.split("=")[0])
          .filter((flag) => MANAGED_LLAMA_FLAGS.has(flag)),
      ),
    );
    const hasEngineOverrides = isAndroid
      ? persistedEngine.android_accelerator !== "auto" ||
        persistedEngine.cpu_threads != null
      : persistedEngine.gpu_offload.mode !== "auto" ||
        persistedEngine.cpu_threads != null ||
        persistedSource.mode !== "bundled" ||
        persistedEngine.extra_args.length > 0;

    const effectiveLaunchPreview =
      inventory?.supervisor.effective_launch_command ??
      status.supervisor.effective_launch_command ??
      null;

    const saveEngineUpdate = async (
      nextEngine: InferenceEngineConfig,
      nextSource?: LlamaServerSource | null,
      successMsg?: string,
    ) => {
      if (!onUpdateEngineConfig || isEngineBusy) return;
      setEngineSaveError(null);
      const ok = await onUpdateEngineConfig(nextEngine, nextSource);
      if (ok && successMsg) {
        toast.success(successMsg);
      }
    };

    return (
      <section className="mx-auto w-full max-w-3xl space-y-4">
        {/* Hardware Profile Card (surfaces status.hardware) */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-3.5">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex items-start gap-3">
              <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
                <Cpu className="h-4 w-4" aria-hidden="true" />
              </div>
              <div>
                <h3 className="text-sm font-semibold text-zinc-100">
                  Hardware Profile
                </h3>
                <p className="text-xs text-zinc-400 mt-0.5">
                  Detected local compute capabilities used for model fit and
                  mesh routing.
                </p>
              </div>
            </div>

            <MetaTag tone="violet">
              Tier: {hw.recommended_tier.toUpperCase()}
            </MetaTag>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400 shrink-0">CPU</span>
              <span
                className="font-mono text-zinc-200 truncate"
                title={`${hw.cpu_brand} (${hw.cpu_cores} cores)`}
              >
                {hw.cpu_brand} ({hw.cpu_cores}c)
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400 shrink-0">GPU</span>
              <span
                className="font-mono text-zinc-200 truncate"
                title={hw.gpu_name}
              >
                {hw.gpu_name}
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400 shrink-0">System Memory</span>
              <span className="font-mono text-zinc-200 tabular-nums">
                {formatMbToGb(hw.total_ram_mb)} ({formatMbToGb(hw.usable_mem_mb)}{" "}
                usable)
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400 shrink-0">Backend</span>
              <span className="font-mono text-zinc-200">
                {hw.recommended_backend} · {hw.os}/{hw.arch}
              </span>
            </div>
            {hw.discrete_vram_mb != null && hw.discrete_vram_mb > 0 && (
              <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2 sm:col-span-2">
                <span className="text-zinc-400 shrink-0">Discrete VRAM</span>
                <span className="font-mono text-zinc-200 tabular-nums">
                  {formatMbToGb(hw.discrete_vram_mb)}
                </span>
              </div>
            )}
          </div>
        </div>

        {/* Inference Engine Configuration Card */}
        {onUpdateEngineConfig && (
          <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
            <div className="p-5 space-y-4">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="flex items-start gap-3 min-w-0">
                  <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
                    <SlidersHorizontal className="h-4 w-4" aria-hidden="true" />
                  </div>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-2">
                      <h3 className="text-sm font-semibold text-zinc-100">
                        Inference Engine (
                        {isAndroid ? "LiteRT-LM" : "llama-server"})
                      </h3>
                      {isEngineBusy && (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin text-violet-400"
                          aria-hidden="true"
                        />
                      )}
                    </div>
                    <p className="text-xs text-zinc-400 mt-0.5">
                      Device-wide engine settings. Context window &amp;{" "}
                      {isAndroid ? "per-model overrides" : "KV cache defaults"}{" "}
                      live in{" "}
                      {onOpenModelsRuntime ? (
                        <button
                          type="button"
                          onClick={onOpenModelsRuntime}
                          className="text-violet-300 hover:text-violet-200 underline underline-offset-2 transition"
                        >
                          Models → Local Runtime
                        </button>
                      ) : (
                        <span className="text-zinc-300">
                          Models → Local Runtime
                        </span>
                      )}
                      .
                    </p>
                  </div>
                </div>

                {hasEngineOverrides && (
                  <button
                    type="button"
                    disabled={isEngineBusy}
                    onClick={() => {
                      const resetEngine: InferenceEngineConfig = {
                        ...persistedEngine,
                        gpu_offload: { mode: "auto" },
                        cpu_threads: null,
                        extra_args: [],
                        android_accelerator: "auto",
                      };
                      void saveEngineUpdate(
                        resetEngine,
                        isAndroid ? null : { mode: "bundled" },
                        "Reset inference engine settings to defaults",
                      );
                    }}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs transition"
                  >
                    <RotateCcw className="h-3 w-3" aria-hidden="true" />
                    Reset to Auto
                  </button>
                )}
              </div>

              {engineSaveError && (
                <Banner variant="error" message={engineSaveError} />
              )}

              {isAndroid ? (
                <div className="space-y-3">
                  {/* Android Hardware Accelerator */}
                  <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 flex flex-wrap items-center justify-between gap-3">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-zinc-200">
                        Hardware Accelerator
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
                        {persistedEngine.android_accelerator === "auto"
                          ? "Tries NPU first, then falls back to GPU and CPU (XNNPACK)."
                          : persistedEngine.android_accelerator === "gpu"
                            ? "Pins LiteRT-LM to the GPU delegate (skips NPU)."
                            : "Pins LiteRT-LM to CPU (XNNPACK) for maximum compatibility."}
                      </div>
                    </div>
                    <SegmentedControl
                      size="sm"
                      ariaLabel="Android hardware accelerator"
                      options={[
                        { value: "auto", label: "Auto" },
                        { value: "gpu", label: "GPU" },
                        { value: "cpu", label: "CPU" },
                      ]}
                      value={persistedEngine.android_accelerator}
                      onChange={(val) => {
                        const next = val as AndroidAcceleratorPreference;
                        if (next === persistedEngine.android_accelerator)
                          return;
                        void saveEngineUpdate(
                          { ...persistedEngine, android_accelerator: next },
                          null,
                          "Updated LiteRT-LM accelerator preference",
                        );
                      }}
                    />
                  </div>

                  {/* Android CPU Threads */}
                  <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 flex flex-wrap items-center justify-between gap-3">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-zinc-200">
                        CPU Threads (XNNPACK)
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
                        {persistedEngine.cpu_threads == null
                          ? "Auto balances decode throughput and thermal headroom."
                          : `Pinned to ${persistedEngine.cpu_threads} threads on CPU fallback.`}
                      </div>
                    </div>
                    <div className="flex items-center gap-2">
                      <SegmentedControl
                        size="sm"
                        ariaLabel="Android CPU threads mode"
                        options={[
                          { value: "auto", label: "Auto" },
                          { value: "cap", label: "Cap" },
                        ]}
                        value={
                          persistedEngine.cpu_threads == null ? "auto" : "cap"
                        }
                        onChange={(val) => {
                          const nextThreads = val === "auto" ? null : 4;
                          if (nextThreads === persistedEngine.cpu_threads)
                            return;
                          void saveEngineUpdate({
                            ...persistedEngine,
                            cpu_threads: nextThreads,
                          });
                        }}
                      />
                      {persistedEngine.cpu_threads != null && (
                        <div className="inline-flex items-center rounded-xl border border-zinc-800 bg-zinc-900 overflow-hidden">
                          <button
                            type="button"
                            disabled={
                              isEngineBusy || persistedEngine.cpu_threads <= 1
                            }
                            aria-label="Decrease CPU threads"
                            onClick={() =>
                              void saveEngineUpdate({
                                ...persistedEngine,
                                cpu_threads: Math.max(
                                  1,
                                  (persistedEngine.cpu_threads ?? 4) - 1,
                                ),
                              })
                            }
                            className="px-2.5 py-1.5 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40 transition"
                          >
                            −
                          </button>
                          <span className="px-2.5 py-1.5 text-xs font-mono tabular-nums text-zinc-100">
                            {persistedEngine.cpu_threads}
                          </span>
                          <button
                            type="button"
                            disabled={
                              isEngineBusy || persistedEngine.cpu_threads >= 8
                            }
                            aria-label="Increase CPU threads"
                            onClick={() =>
                              void saveEngineUpdate({
                                ...persistedEngine,
                                cpu_threads: Math.min(
                                  8,
                                  (persistedEngine.cpu_threads ?? 4) + 1,
                                ),
                              })
                            }
                            className="px-2.5 py-1.5 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40 transition"
                          >
                            +
                          </button>
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              ) : (
                <div className="space-y-3">
                  {/* Desktop GPU Offload (-ngl) */}
                  <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-zinc-200">
                          GPU Offload (<span className="font-mono">-ngl</span>)
                        </div>
                        <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
                          {persistedEngine.gpu_offload.mode === "auto"
                            ? "Auto uses llama-server --fit to offload all layers and spill overflow cleanly."
                            : persistedEngine.gpu_offload.mode === "cpu_only"
                              ? "Forces CPU-only execution (-ngl 0), keeping your GPU free."
                              : `Pins ${persistedEngine.gpu_offload.layers} GPU layers (-ngl ${persistedEngine.gpu_offload.layers}), bypassing automatic --fit.`}
                        </div>
                      </div>
                      <SegmentedControl
                        size="sm"
                        ariaLabel="GPU offload mode"
                        options={[
                          { value: "auto", label: "Auto (Fit)" },
                          { value: "cpu_only", label: "CPU Only" },
                          { value: "custom", label: "Custom" },
                        ]}
                        value={persistedEngine.gpu_offload.mode}
                        onChange={(val) => {
                          const nextMode: GpuOffloadMode =
                            val === "cpu_only"
                              ? { mode: "cpu_only" }
                              : val === "custom"
                                ? {
                                    mode: "custom",
                                    layers: customLayersDraft,
                                  }
                                : { mode: "auto" };
                          if (
                            nextMode.mode === persistedEngine.gpu_offload.mode
                          ) {
                            return;
                          }
                          void saveEngineUpdate({
                            ...persistedEngine,
                            gpu_offload: nextMode,
                          });
                        }}
                      />
                    </div>

                    {persistedEngine.gpu_offload.mode === "custom" && (
                      <div className="flex flex-wrap items-center justify-between gap-2 pt-2.5 border-t border-zinc-800/70">
                        <span className="text-[0.6875rem] text-zinc-400">
                          GPU layers to offload (0–999)
                        </span>
                        <div className="flex items-center gap-2">
                          <input
                            type="number"
                            min={0}
                            max={999}
                            value={customLayersDraft}
                            onChange={(e) => {
                              const n = Number(e.target.value);
                              if (Number.isFinite(n)) {
                                setCustomLayersDraft(
                                  Math.max(0, Math.min(999, Math.round(n))),
                                );
                              }
                            }}
                            className="w-20 rounded-lg border border-zinc-700 bg-zinc-900 px-2.5 py-1.5 text-xs font-mono tabular-nums text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                          />
                          <button
                            type="button"
                            disabled={
                              isEngineBusy ||
                              customLayersDraft ===
                                persistedEngine.gpu_offload.layers
                            }
                            onClick={() =>
                              void saveEngineUpdate(
                                {
                                  ...persistedEngine,
                                  gpu_offload: {
                                    mode: "custom",
                                    layers: customLayersDraft,
                                  },
                                },
                                null,
                                `Pinned GPU offload to ${customLayersDraft} layers`,
                              )
                            }
                            className="px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition"
                          >
                            Apply
                          </button>
                        </div>
                      </div>
                    )}
                  </div>

                  {/* Desktop CPU Threads */}
                  <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 flex flex-wrap items-center justify-between gap-3">
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-zinc-200">
                        CPU Threads (<span className="font-mono">--threads</span>
                        )
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
                        {persistedEngine.cpu_threads == null
                          ? "Auto selects thread count for host-side & CPU layers."
                          : `Capped at ${persistedEngine.cpu_threads} threads.`}
                      </div>
                    </div>
                    <div className="flex items-center gap-2">
                      <SegmentedControl
                        size="sm"
                        ariaLabel="Desktop CPU threads mode"
                        options={[
                          { value: "auto", label: "Auto" },
                          { value: "cap", label: "Cap" },
                        ]}
                        value={
                          persistedEngine.cpu_threads == null ? "auto" : "cap"
                        }
                        onChange={(val) => {
                          const defaultCap = Math.max(
                            1,
                            Math.min(16, Math.floor(hw.cpu_cores / 2) || 4),
                          );
                          const nextThreads =
                            val === "auto" ? null : defaultCap;
                          if (nextThreads === persistedEngine.cpu_threads)
                            return;
                          void saveEngineUpdate({
                            ...persistedEngine,
                            cpu_threads: nextThreads,
                          });
                        }}
                      />
                      {persistedEngine.cpu_threads != null && (
                        <div className="inline-flex items-center rounded-xl border border-zinc-800 bg-zinc-900 overflow-hidden">
                          <button
                            type="button"
                            disabled={
                              isEngineBusy || persistedEngine.cpu_threads <= 1
                            }
                            aria-label="Decrease CPU threads"
                            onClick={() =>
                              void saveEngineUpdate({
                                ...persistedEngine,
                                cpu_threads: Math.max(
                                  1,
                                  (persistedEngine.cpu_threads ?? 4) - 1,
                                ),
                              })
                            }
                            className="px-2.5 py-1.5 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40 transition"
                          >
                            −
                          </button>
                          <span className="px-2.5 py-1.5 text-xs font-mono tabular-nums text-zinc-100">
                            {persistedEngine.cpu_threads}
                          </span>
                          <button
                            type="button"
                            disabled={
                              isEngineBusy || persistedEngine.cpu_threads >= 64
                            }
                            aria-label="Increase CPU threads"
                            onClick={() =>
                              void saveEngineUpdate({
                                ...persistedEngine,
                                cpu_threads: Math.min(
                                  64,
                                  (persistedEngine.cpu_threads ?? 4) + 1,
                                ),
                              })
                            }
                            className="px-2.5 py-1.5 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40 transition"
                          >
                            +
                          </button>
                        </div>
                      )}
                    </div>
                  </div>

                  {/* Desktop llama-server Binary Source */}
                  <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3.5 space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-zinc-200">
                          llama-server Binary
                        </div>
                        <div className="text-[0.6875rem] text-zinc-400 mt-0.5">
                          {binaryModeDraft === "bundled"
                            ? "Prefers Symphony's bundled llama-server binary, falling back to PATH in dev builds."
                            : binaryModeDraft === "auto"
                              ? "Auto-discovers llama-server on PATH first, falling back to bundled or managed binary."
                              : "Uses an explicit local llama-server executable path."}
                        </div>
                      </div>
                      <SegmentedControl
                        size="sm"
                        ariaLabel="llama-server binary source"
                        options={[
                          { value: "bundled", label: "Bundled" },
                          { value: "auto", label: "Auto" },
                          { value: "custom", label: "Custom" },
                        ]}
                        value={binaryModeDraft}
                        onChange={(val) => {
                          if (val === "bundled") {
                            setBinaryModeDraft("bundled");
                            if (persistedBinaryMode !== "bundled") {
                              void saveEngineUpdate(
                                persistedEngine,
                                { mode: "bundled" },
                                "Switched llama-server binary to Bundled",
                              );
                            }
                          } else if (val === "auto") {
                            setBinaryModeDraft("auto");
                            if (persistedBinaryMode !== "auto") {
                              void saveEngineUpdate(
                                persistedEngine,
                                { mode: "system_preferred", explicit_path: null },
                                "Switched llama-server binary to Auto discovery",
                              );
                            }
                          } else {
                            setBinaryModeDraft("custom");
                            if (
                              !customBinaryDraft.trim() &&
                              inventory?.llama_server?.path
                            ) {
                              setCustomBinaryDraft(inventory.llama_server.path);
                            }
                          }
                        }}
                      />
                    </div>

                    {binaryModeDraft === "custom" && (
                      <div className="flex flex-wrap items-center gap-2 pt-2.5 border-t border-zinc-800/70">
                        <input
                          type="text"
                          value={customBinaryDraft}
                          onChange={(e) => setCustomBinaryDraft(e.target.value)}
                          placeholder="/opt/homebrew/bin/llama-server"
                          className="flex-1 min-w-0 rounded-lg border border-zinc-700 bg-zinc-900 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                        />
                        <button
                          type="button"
                          disabled={
                            isEngineBusy ||
                            !customBinaryDraft.trim() ||
                            (persistedBinaryMode === "custom" &&
                              customBinaryDraft.trim() ===
                                persistedExplicitPath.trim())
                          }
                          onClick={() =>
                            void saveEngineUpdate(
                              persistedEngine,
                              {
                                mode: "system_preferred",
                                explicit_path: customBinaryDraft.trim(),
                              },
                              "Saved custom llama-server binary path",
                            )
                          }
                          className="px-3.5 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition shrink-0"
                        >
                          Save Path
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>

            {/* Collapsible Advanced Flags & Effective Launch Preview */}
            <div className="border-t border-zinc-800/80">
              <button
                type="button"
                onClick={() => setAdvancedEngineOpen((prev) => !prev)}
                className="w-full px-5 py-3 flex items-center justify-between text-xs font-medium text-zinc-400 hover:text-zinc-200 transition"
              >
                <span>
                  {isAndroid
                    ? "Effective LiteRT-LM Config"
                    : "Advanced Flags & Effective Launch Command"}
                </span>
                {advancedEngineOpen ? (
                  <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>

              {advancedEngineOpen && (
                <div className="px-5 pb-5 space-y-3.5">
                  {!isAndroid && (
                    <div className="space-y-2">
                      <label
                        htmlFor="llama-extra-args"
                        className="text-xs font-medium text-zinc-200 block"
                      >
                        Extra CLI Arguments (optional)
                      </label>
                      <div className="flex flex-wrap items-center gap-2">
                        <input
                          id="llama-extra-args"
                          type="text"
                          value={extraArgsDraft}
                          onChange={(e) => setExtraArgsDraft(e.target.value)}
                          placeholder="e.g. --device Vulkan0 --cache-ram 4096"
                          className="flex-1 min-w-0 rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                        />
                        <button
                          type="button"
                          disabled={
                            isEngineBusy ||
                            blockedExtraFlags.length > 0 ||
                            extraArgsDraft.trim() ===
                              persistedEngine.extra_args.join(" ").trim()
                          }
                          onClick={() =>
                            void saveEngineUpdate(
                              {
                                ...persistedEngine,
                                extra_args: parsedExtraTokens,
                              },
                              null,
                              "Saved extra llama-server CLI arguments",
                            )
                          }
                          className="px-3.5 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition shrink-0"
                        >
                          Save Flags
                        </button>
                      </div>
                      {blockedExtraFlags.length > 0 ? (
                        <Banner
                          variant="error"
                          message={`Blocked Symphony-managed flag(s): ${blockedExtraFlags.join(", ")}. These are managed automatically to preserve loopback isolation and preemption.`}
                        />
                      ) : (
                        <p className="text-[0.6875rem] text-zinc-400">
                          Appended to{" "}
                          <span className="font-mono">llama-server</span> on
                          next idle reload. Managed flags (
                          <span className="font-mono">--host</span>,{" "}
                          <span className="font-mono">--port</span>,{" "}
                          <span className="font-mono">--model</span>,{" "}
                          <span className="font-mono">--parallel</span>,{" "}
                          <span className="font-mono">--ctx-size</span>) are
                          protected.
                        </p>
                      )}
                    </div>
                  )}

                  <div className="rounded-xl border border-zinc-800 bg-zinc-950/70 overflow-hidden">
                    <div className="px-3 py-2 border-b border-zinc-800/80 flex items-center justify-between gap-2">
                      <span className="text-[0.6875rem] font-medium text-zinc-400">
                        {isAndroid
                          ? "Active LiteRT-LM Configuration"
                          : "Active Launch Command"}
                      </span>
                      {effectiveLaunchPreview && (
                        <CopyButton
                          copied={copiedKey === "launch_cmd"}
                          onCopy={() => {
                            void copyTextToClipboard(effectiveLaunchPreview);
                            setCopiedKey("launch_cmd");
                            if (copyTimerRef.current !== null) {
                              window.clearTimeout(copyTimerRef.current);
                            }
                            copyTimerRef.current = window.setTimeout(
                              () => setCopiedKey(null),
                              1800,
                            );
                          }}
                          label="Copy"
                          copiedLabel="Copied"
                          title="Copy active launch configuration"
                        />
                      )}
                    </div>
                    <pre className="p-3 text-[0.6875rem] font-mono text-zinc-300 overflow-x-auto whitespace-pre-wrap break-all leading-relaxed">
                      {effectiveLaunchPreview ??
                        "No local model is currently loaded. Load a model in Models → Local Runtime to inspect the active launch command."}
                    </pre>
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {/* Application & Runtime Card */}
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-3.5">
          <div className="flex flex-wrap items-center justify-between gap-2.5">
            <div className="flex items-center gap-2.5">
              <ShieldCheck
                className="h-4 w-4 text-violet-300"
                aria-hidden="true"
              />
              <h3 className="text-sm font-semibold text-zinc-100">
                Application &amp; Runtime
              </h3>
            </div>
            <CopyButton
              copied={copiedKey === "diagnostics"}
              onCopy={handleCopyDiagnostics}
              label="Copy Diagnostics"
              copiedLabel="Copied"
              title="Copy hardware and runtime diagnostic summary"
            />
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400">Version</span>
              <span className="font-mono text-zinc-200">Symphony v0.1</span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400">Runtime Mode</span>
              <span className="font-mono text-zinc-200">
                In-Process Engine (:{status.daemon_port})
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400">Mesh Port</span>
              <span className="font-mono text-zinc-200">
                :{status.mesh_port} (mTLS 1.3)
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400">Secret Storage</span>
              <span className="font-mono text-zinc-200">
                {status.secret_backend === "android_keystore"
                  ? "Android Keystore"
                  : status.secret_backend === "os_keychain"
                    ? "OS Keychain"
                    : "0600 Vault"}
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400">Uptime</span>
              <span className="font-mono text-zinc-200 tabular-nums">
                {formatDuration(status.daemon_uptime_secs)}
              </span>
            </div>
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex items-center justify-between gap-2">
              <span className="text-zinc-400">Device Name</span>
              <span className="font-mono text-zinc-200 truncate">
                {status.display_name}
              </span>
            </div>
          </div>
        </div>
      </section>
    );
  };

  const renderWebSearchPane = () => (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-2">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h2 className="text-sm font-semibold text-zinc-100">
              Web, Stack Overflow & GitHub Search
            </h2>
            <p className="text-xs text-zinc-400 mt-1 leading-relaxed">
              Stack Overflow (300 req/day) and GitHub Issues/Repos (10 search
              req/min, 60 REST req/hr) work out of the box with no API keys.
              Optional keys below are stored locally on this device (0600) and
              never synced over the mesh.
            </p>
          </div>
          <button
            type="button"
            onClick={() => void loadWebSearchConfig()}
            disabled={webSearchLoading}
            className="border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition inline-flex items-center gap-1.5 shrink-0"
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${webSearchLoading ? "animate-spin" : ""}`}
              aria-hidden="true"
            />
            Refresh
          </button>
        </div>
        {webSearchError && (
          <Banner
            variant="error"
            message={webSearchError}
            onDismiss={() => setWebSearchError(null)}
          />
        )}
      </div>

      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        {/* SearXNG URL */}
        <div className="p-4 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <div>
              <label
                htmlFor="ws-searxng"
                className="text-xs font-semibold text-zinc-100"
              >
                Self-Hosted SearXNG URL
              </label>
              <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                Preferred backend for general web search. Env fallback:{" "}
                <code className="font-mono text-zinc-300">
                  SYMPHONY_SEARXNG_URL
                </code>
              </p>
            </div>
            {webSearchStatus?.searxng_url && (
              <MetaTag
                tone={webSearchStatus.searxng_from_env ? "amber" : "emerald"}
              >
                {webSearchStatus.searxng_from_env ? "Env" : "Saved"}
              </MetaTag>
            )}
          </div>
          <div className="flex items-center gap-2">
            <input
              id="ws-searxng"
              type="url"
              value={searxngDraft}
              onChange={(e) => setSearxngDraft(e.target.value)}
              placeholder="https://search.example.com"
              className="flex-1 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            {webSearchStatus?.searxng_url && !webSearchStatus.searxng_from_env && (
              <button
                type="button"
                disabled={webSearchSaving}
                onClick={() => void handleSaveWebSearch({ searxng_url: "" })}
                className="border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
              >
                Clear
              </button>
            )}
          </div>
        </div>

        {/* Brave Search API Key */}
        <div className="p-4 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <div>
              <label
                htmlFor="ws-brave"
                className="text-xs font-semibold text-zinc-100"
              >
                Brave Search API Key
              </label>
              <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                Used for general web search when SearXNG is unset. Env fallback:{" "}
                <code className="font-mono text-zinc-300">
                  SYMPHONY_BRAVE_API_KEY
                </code>
              </p>
            </div>
            {webSearchStatus?.brave_api_key_set && (
              <MetaTag
                tone={webSearchStatus.brave_from_env ? "amber" : "emerald"}
              >
                {webSearchStatus.brave_from_env
                  ? `Env (${webSearchStatus.brave_api_key_hint ?? "set"})`
                  : webSearchStatus.brave_api_key_hint ?? "Saved"}
              </MetaTag>
            )}
          </div>
          <div className="flex items-center gap-2">
            <input
              id="ws-brave"
              type="password"
              autoComplete="off"
              value={braveDraft}
              onChange={(e) => setBraveDraft(e.target.value)}
              placeholder={
                webSearchStatus?.brave_api_key_set
                  ? "Enter new key to replace…"
                  : "BSA…"
              }
              className="flex-1 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            {webSearchStatus?.brave_api_key_set &&
              !webSearchStatus.brave_from_env && (
                <button
                  type="button"
                  disabled={webSearchSaving}
                  onClick={() =>
                    void handleSaveWebSearch({ brave_api_key: "" })
                  }
                  className="border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                >
                  Clear
                </button>
              )}
          </div>
        </div>

        {/* GitHub Token */}
        <div className="p-4 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <div>
              <label
                htmlFor="ws-github"
                className="text-xs font-semibold text-zinc-100"
              >
                GitHub Personal Access Token
              </label>
              <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                Raises GitHub limits to 30 search req/min & 5,000 REST req/hr.
                Env fallback:{" "}
                <code className="font-mono text-zinc-300">
                  SYMPHONY_GITHUB_TOKEN
                </code>{" "}
                / <code className="font-mono text-zinc-300">GITHUB_TOKEN</code>
              </p>
            </div>
            {webSearchStatus?.github_token_set && (
              <MetaTag
                tone={webSearchStatus.github_from_env ? "amber" : "emerald"}
              >
                {webSearchStatus.github_from_env
                  ? `Env (${webSearchStatus.github_token_hint ?? "set"})`
                  : webSearchStatus.github_token_hint ?? "Saved"}
              </MetaTag>
            )}
          </div>
          <div className="flex items-center gap-2">
            <input
              id="ws-github"
              type="password"
              autoComplete="off"
              value={githubDraft}
              onChange={(e) => setGithubDraft(e.target.value)}
              placeholder={
                webSearchStatus?.github_token_set
                  ? "Enter new token to replace…"
                  : "ghp_… or github_pat_…"
              }
              className="flex-1 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            {webSearchStatus?.github_token_set &&
              !webSearchStatus.github_from_env && (
                <button
                  type="button"
                  disabled={webSearchSaving}
                  onClick={() => void handleSaveWebSearch({ github_token: "" })}
                  className="border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                >
                  Clear
                </button>
              )}
          </div>
        </div>

        {/* Stack Exchange App Key */}
        <div className="p-4 space-y-2">
          <div className="flex items-center justify-between gap-2">
            <div>
              <label
                htmlFor="ws-se"
                className="text-xs font-semibold text-zinc-100"
              >
                Stack Exchange App Key
              </label>
              <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                Raises Stack Overflow daily quota from 300 to 10,000 req/day.
                Env fallback:{" "}
                <code className="font-mono text-zinc-300">
                  SYMPHONY_STACKEXCHANGE_KEY
                </code>
              </p>
            </div>
            {webSearchStatus?.stackexchange_key_set && (
              <MetaTag
                tone={
                  webSearchStatus.stackexchange_from_env ? "amber" : "emerald"
                }
              >
                {webSearchStatus.stackexchange_from_env
                  ? `Env (${webSearchStatus.stackexchange_key_hint ?? "set"})`
                  : webSearchStatus.stackexchange_key_hint ?? "Saved"}
              </MetaTag>
            )}
          </div>
          <div className="flex items-center gap-2">
            <input
              id="ws-se"
              type="password"
              autoComplete="off"
              value={stackExchangeDraft}
              onChange={(e) => setStackExchangeDraft(e.target.value)}
              placeholder={
                webSearchStatus?.stackexchange_key_set
                  ? "Enter new key to replace…"
                  : "Optional Stack Exchange key"
              }
              className="flex-1 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            {webSearchStatus?.stackexchange_key_set &&
              !webSearchStatus.stackexchange_from_env && (
                <button
                  type="button"
                  disabled={webSearchSaving}
                  onClick={() =>
                    void handleSaveWebSearch({ stackexchange_key: "" })
                  }
                  className="border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                >
                  Clear
                </button>
              )}
          </div>
        </div>

        {/* Save footer */}
        <div className="px-4 py-3 bg-zinc-950/40 flex items-center justify-between gap-3">
          <span className="text-[0.6875rem] text-zinc-400">
            Leave secret fields blank to keep existing saved keys.
          </span>
          <button
            type="button"
            disabled={webSearchSaving}
            onClick={() => void handleSaveWebSearch()}
            className="bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium min-h-10 px-4 py-2 rounded-full transition inline-flex items-center gap-1.5"
          >
            {webSearchSaving && (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            )}
            Save Changes
          </button>
        </div>
      </div>
    </section>
  );

  const renderActiveDetailPane = () => {
    switch (selectedSection) {
      case "appearance":
        return renderAppearancePane();
      case "notifications":
        return renderNotificationsPane();
      case "storage":
        return renderStoragePane();
      case "runtime":
        return renderRuntimePane();
      case "web_search":
        return renderWebSearchPane();
      case "errors":
        return <ErrorLogView embedded onCountChange={onErrorLogCountChange} />;
      case "licenses":
        return <LicensesView key="licenses" embedded section="licenses" />;
      case "attributions":
        return (
          <LicensesView key="attributions" embedded section="attributions" />
        );
    }
  };

  const activeMeta = SECTION_META[selectedSection];

  return (
    <div
      ref={splitContainerRef}
      className="flex-1 flex flex-col lg:flex-row min-h-0 min-w-0 overflow-hidden bg-zinc-950"
    >
      {/* Mobile Unified Single-Row Top Header (< lg) */}
      <header className="lg:hidden shrink-0 z-30 border-b border-zinc-800/90 bg-zinc-950/95 backdrop-blur px-3 pb-2.5 safe-top flex items-center justify-between gap-2">
        {mobileDetailOpen ? (
          <button
            type="button"
            onClick={() => setMobileDetailOpen(false)}
            aria-label="Back to settings sections"
            className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
          >
            <ArrowLeft className="h-5 w-5" aria-hidden="true" />
          </button>
        ) : (
          <button
            type="button"
            onClick={onOpenMobileNav}
            aria-label="Back to menu"
            className="md:hidden relative h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
          >
            <ArrowLeft className="h-5 w-5" aria-hidden="true" />
            {hasMobileNavActivity && (
              <span className="absolute top-2 right-2 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
            )}
          </button>
        )}

        <div className="flex-1 min-w-0 px-1">
          <h2 className="text-sm font-semibold text-zinc-100 leading-tight truncate">
            {mobileDetailOpen ? activeMeta.label : "Settings"}
          </h2>
          <div className="text-[0.6875rem] text-zinc-400 truncate leading-tight mt-0.5">
            {mobileDetailOpen
              ? activeMeta.subtitle
              : `${status.display_name} · :${status.daemon_port}`}
          </div>
        </div>
      </header>

      {/* Mobile Full-Screen Rail List (< lg when !mobileDetailOpen) */}
      {!mobileDetailOpen && (
        <div className="lg:hidden flex-1 flex flex-col min-h-0 overflow-hidden bg-zinc-950">
          {renderRailContent(true)}
        </div>
      )}

      {/* Desktop Collapsible & Resizable Left Rail (lg+) */}
      {railOpen && (
        <>
          <aside
            style={{ width: `${railWidth}px` }}
            aria-label="Settings sections"
            className="hidden lg:flex shrink-0 flex-col min-w-0 min-h-0 bg-zinc-900/35 overflow-hidden"
          >
            {renderRailContent(false)}
          </aside>

          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize settings panel"
            aria-valuemin={RAIL_MIN_WIDTH}
            aria-valuemax={RAIL_MAX_WIDTH}
            aria-valuenow={railWidth}
            tabIndex={0}
            title="Drag to resize · Double-click to reset"
            onPointerDown={handleRailPointerDown}
            onPointerMove={handleRailPointerMove}
            onPointerUp={finishRailDrag}
            onPointerCancel={finishRailDrag}
            onDoubleClick={() => {
              const next = clampRailWidth(
                RAIL_DEFAULT_WIDTH,
                splitContainerRef.current?.clientWidth,
              );
              setRailWidth(next);
              persistRailWidth(next);
            }}
            onKeyDown={handleRailKeyDown}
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

      {/* Right Workspace Pane (desktop always visible, mobile visible when mobileDetailOpen) */}
      <div
        className={`${
          mobileDetailOpen ? "flex" : "hidden lg:flex"
        } flex-1 flex-col min-w-0 min-h-0 overflow-hidden bg-zinc-950`}
      >
        {/* Desktop Quiet Studio Top Bar */}
        <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            <button
              type="button"
              onClick={() => setRailOpen((prev) => !prev)}
              aria-label={railOpen ? "Hide settings rail" : "Show settings rail"}
              title={railOpen ? "Hide settings rail" : "Show settings rail"}
              className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
            >
              {railOpen ? (
                <ChevronFirst className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronLast className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>

            <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
              <Settings
                className="h-3.5 w-3.5 text-violet-400"
                aria-hidden="true"
              />
              <span>Settings</span>
            </span>
            <span className="text-zinc-600 text-xs shrink-0">/</span>
            <h1 className="text-sm font-semibold text-zinc-100 truncate">
              {activeMeta.label}
            </h1>
          </div>

          <div className="flex items-center gap-2 text-[0.6875rem] text-zinc-500 font-mono shrink-0">
            <span>{status.display_name}</span>
            <span className="text-zinc-700">·</span>
            <span>:{status.daemon_port}</span>
          </div>
        </header>

        {/* Scrollable Detail Pane */}
        <div className="flex-1 min-h-0 overflow-y-auto px-4 sm:px-6 py-5 safe-bottom">
          {renderActiveDetailPane()}
        </div>
      </div>
    </div>
  );
}
