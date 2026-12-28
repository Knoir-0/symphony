import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  ArrowLeft,
  ChevronFirst,
  ChevronLast,
  ChevronRight,
  Cloud,
  Cpu,
  HardDriveDownload,
  Loader2,
  PackagePlus,
  Plus,
  Search,
  ShieldCheck,
  X,
} from "lucide-react";
import { formatBytes } from "../api";
import type {
  ExternalProviderConfig,
  ExternalProviderPolicy,
  ExternalProviderProtocol,
  ExternalProviderTestResult,
  InferenceEngineConfig,
  KvCacheQuant,
  ModelInferenceOverride,
  ModelsInventorySnapshot,
  SupervisorStatus,
  UpsertExternalProviderRequest,
} from "../types";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { Switch } from "./ui/Switch";
import {
  LocalCatalogPane,
  type CatalogFilter,
} from "./models/LocalCatalogPane";
import { CustomCatalogPane } from "./models/CustomCatalogPane";
import { LocalRuntimePane } from "./models/LocalRuntimePane";
import { ProviderDetailPane } from "./models/ProviderDetailPane";
import { ExternalPolicyPane } from "./models/ExternalPolicyPane";
import { protocolLabel } from "./models/providerPresets";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";

const MODELS_RAIL_WIDTH_KEY = "symphony.modelsRailWidth";
const MODELS_RAIL_OPEN_KEY = "symphony.modelsRailOpen";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

type StudioSelection =
  | { kind: "local" }
  | { kind: "catalog" }
  | { kind: "custom_catalog" }
  | { kind: "policy" }
  | { kind: "provider"; providerId: string }
  | { kind: "add_provider"; presetId: string }
  | { kind: "edit_provider"; providerId: string };

function readStoredRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(MODELS_RAIL_WIDTH_KEY);
    if (raw) {
      const parsed = Number(raw);
      if (Number.isFinite(parsed)) {
        return Math.round(
          Math.min(RAIL_MAX_WIDTH, Math.max(RAIL_MIN_WIDTH, parsed)),
        );
      }
    }
  } catch {
    // ignore storage errors
  }
  return RAIL_DEFAULT_WIDTH;
}

function readStoredRailOpen(): boolean {
  try {
    return window.localStorage.getItem(MODELS_RAIL_OPEN_KEY) !== "false";
  } catch {
    return true;
  }
}

export interface ModelsViewProps {
  // Local runtime & inventory
  inventory: ModelsInventorySnapshot;
  sup: SupervisorStatus;
  isModelBusy: string | null;
  customUrl: string;
  customName: string;
  customSha256: string;
  localGgufPath: string;
  copiedDeviceField: string | null;
  onSetCustomUrl: (value: string) => void;
  onSetCustomName: (value: string) => void;
  onSetCustomSha256: (value: string) => void;
  onSetLocalGgufPath: (value: string) => void;
  onCopyDeviceField: (field: string, value: string) => void;
  onLoadModel: (modelId: string) => void;
  onUnloadModel: () => void;
  onUpdateInferenceSettings: (
    contextLengthOverride: number | null,
    kvCacheQuant: KvCacheQuant,
  ) => void;
  onSetModelContextOverride: (
    modelId: string,
    contextLength: number | null,
  ) => void;
  onUpdateEngineConfig: (engine: InferenceEngineConfig) => Promise<boolean>;
  onSetModelInferenceOverride: (
    modelId: string,
    overrideCfg: ModelInferenceOverride | null,
  ) => void;
  onOpenRuntimeSettings?: () => void;
  onDeleteModel: (modelId: string) => void;
  onCatalogDownload: (modelId: string) => void;
  onCustomCatalogDownload: (entryId: string) => void;
  onDeleteCustomCatalogEntry: (entryId: string) => void;
  onCancelDownload: (modelId: string) => void;
  onCustomDownload: (e: FormEvent) => Promise<boolean>;
  onImportLocal: (e: FormEvent) => Promise<boolean>;
  onPickAndImportLocal: () => Promise<boolean>;
  onOpenChat: () => void;

  // External providers & routing policy
  providers: ExternalProviderConfig[];
  policy: ExternalProviderPolicy;
  busyProviderId: string | null;
  isTestingAll: boolean;
  onUpsertProvider: (
    request: UpsertExternalProviderRequest,
  ) => Promise<ExternalProviderConfig | null>;
  onDeleteProvider: (providerId: string) => Promise<void>;
  onToggleProvider: (providerId: string, enabled: boolean) => Promise<void>;
  onTestProvider: (providerId: string) => Promise<void>;
  onTestAllProviders: () => Promise<void>;
  onTestDraft: (args: {
    protocol: ExternalProviderProtocol;
    baseUrl: string;
    apiKey?: string | null;
    existingProviderId?: string | null;
  }) => Promise<ExternalProviderTestResult>;
  onUpdatePolicy: (policy: ExternalProviderPolicy) => Promise<void>;

  // Studio shell props
  initialFocus?: "local" | "external";
  isDeviceComputing?: boolean;
  isServingRemoteCompute?: boolean;
  hasMobileNavActivity?: boolean;
  onOpenMobileNav?: () => void;
  onSetSection?: (section: "orchestrate" | "mesh") => void;
}

export function ModelsView({
  inventory,
  sup,
  isModelBusy,
  customUrl,
  customName,
  customSha256,
  localGgufPath,
  copiedDeviceField,
  onSetCustomUrl,
  onSetCustomName,
  onSetCustomSha256,
  onSetLocalGgufPath,
  onCopyDeviceField,
  onLoadModel,
  onUnloadModel,
  onUpdateInferenceSettings,
  onSetModelContextOverride,
  onUpdateEngineConfig,
  onSetModelInferenceOverride,
  onOpenRuntimeSettings,
  onDeleteModel,
  onCatalogDownload,
  onCustomCatalogDownload,
  onDeleteCustomCatalogEntry,
  onCancelDownload,
  onCustomDownload,
  onImportLocal,
  onPickAndImportLocal,
  onOpenChat,
  providers,
  policy,
  busyProviderId,
  isTestingAll,
  onUpsertProvider,
  onDeleteProvider,
  onToggleProvider,
  onTestProvider,
  onTestAllProviders,
  onTestDraft,
  onUpdatePolicy,
  initialFocus = "local",
  isDeviceComputing = false,
  isServingRemoteCompute = false,
  hasMobileNavActivity = false,
  onOpenMobileNav,
  onSetSection,
}: ModelsViewProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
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

  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const isMobileStudioViewport = useMediaQuery("(max-width: 1023px)");

  useAndroidBackHandler(
    isMobileStudioViewport && mobileDetailOpen,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );
  const [railSearch, setRailSearch] = useState("");
  const [catalogFilter, setCatalogFilter] = useState<CatalogFilter>("all");
  const [isSavingProvider, setIsSavingProvider] = useState(false);

  const [selection, setSelection] = useState<StudioSelection>(() => {
    if (initialFocus === "external") {
      return providers.length > 0
        ? { kind: "provider", providerId: providers[0].id }
        : { kind: "policy" };
    }
    return { kind: "local" };
  });

  // React to deep-link focus changes (e.g. from Orchestrate "Manage Providers")
  useEffect(() => {
    if (initialFocus === "external") {
      setSelection(
        providers.length > 0
          ? { kind: "provider", providerId: providers[0].id }
          : { kind: "policy" },
      );
      setMobileDetailOpen(true);
    }
  }, [initialFocus]);

  // Keep selected provider valid if deleted
  useEffect(() => {
    if (
      (selection.kind === "provider" || selection.kind === "edit_provider") &&
      !providers.some((p) => p.id === selection.providerId)
    ) {
      setSelection(
        providers.length > 0
          ? { kind: "provider", providerId: providers[0].id }
          : { kind: "policy" },
      );
    }
  }, [selection, providers]);

  // Persist rail state
  useEffect(() => {
    try {
      window.localStorage.setItem(MODELS_RAIL_OPEN_KEY, String(railOpen));
    } catch {
      // ignore storage errors
    }
  }, [railOpen]);

  const persistRailWidth = useCallback((w: number) => {
    try {
      window.localStorage.setItem(MODELS_RAIL_WIDTH_KEY, String(w));
    } catch {
      // ignore storage errors
    }
  }, []);

  const clampRailWidth = useCallback((raw: number) => {
    const containerW = containerRef.current?.clientWidth ?? 1200;
    const maxAllowed = Math.min(
      RAIL_MAX_WIDTH,
      Math.max(RAIL_MIN_WIDTH, containerW - MAIN_COLUMN_MIN_WIDTH),
    );
    return Math.round(Math.min(maxAllowed, Math.max(RAIL_MIN_WIDTH, raw)));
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
      const next = clampRailWidth(drag.startWidth + (e.clientX - drag.startX));
      setRailWidth(next);
    },
    [clampRailWidth],
  );

  const finishRailResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const finalW = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
      );
      setRailWidth(finalW);
      persistRailWidth(finalW);
      railDragRef.current = null;
      setIsResizingRail(false);
    },
    [clampRailWidth, persistRailWidth],
  );

  const handleRailResizeDoubleClick = useCallback(() => {
    const resetW = clampRailWidth(RAIL_DEFAULT_WIDTH);
    setRailWidth(resetW);
    persistRailWidth(resetW);
  }, [clampRailWidth, persistRailWidth]);

  const handleRailResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        const next = clampRailWidth(railWidth - RAIL_KEYBOARD_STEP);
        setRailWidth(next);
        persistRailWidth(next);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        const next = clampRailWidth(railWidth + RAIL_KEYBOARD_STEP);
        setRailWidth(next);
        persistRailWidth(next);
      } else if (e.key === "Home" || e.key === "0") {
        e.preventDefault();
        const next = clampRailWidth(RAIL_DEFAULT_WIDTH);
        setRailWidth(next);
        persistRailWidth(next);
      }
    },
    [clampRailWidth, persistRailWidth, railWidth],
  );

  // Derived summaries
  const hw = inventory.hardware;
  const isAndroid = hw.platform === "android";
  const totalDiskBytes = inventory.installed.reduce(
    (acc, m) => acc + m.size_bytes,
    0,
  );
  const activeDownloadsCount = inventory.downloads.filter(
    (d) =>
      d.state === "downloading" ||
      d.state === "resolving_metadata" ||
      d.state === "verifying_sha256",
  ).length;
  const lanAvailableCount = inventory.catalog.filter(
    (c) => c.lan_peers && c.lan_peers.length > 0 && !c.is_installed,
  ).length;
  const customCatalogEntries = inventory.custom_catalog ?? [];
  const compatibleCustomCount = customCatalogEntries.filter(
    (c) => c.is_compatible,
  ).length;
  const customLanAvailableCount = customCatalogEntries.filter(
    (c) => c.is_compatible && c.lan_peers.length > 0 && !c.is_installed,
  ).length;
  const loadedModelName =
    sup.state === "ready" && sup.loaded_model_id
      ? (inventory.installed.find((m) => m.model_id === sup.loaded_model_id)
          ?.display_name ?? sup.loaded_model_id)
      : null;

  const q = railSearch.trim().toLowerCase();
  const filteredProviders = useMemo(() => {
    if (!q) return providers;
    return providers.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.base_url.toLowerCase().includes(q) ||
        protocolLabel(p.protocol).toLowerCase().includes(q) ||
        p.models.some(
          (m) =>
            m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q),
        ),
    );
  }, [providers, q]);

  const selectedProvider =
    selection.kind === "provider" || selection.kind === "edit_provider"
      ? (providers.find((p) => p.id === selection.providerId) ?? null)
      : null;

  const openAddProvider = (presetId = "anthropic") => {
    selectItem({ kind: "add_provider", presetId });
  };

  const openEditProvider = (provider: ExternalProviderConfig) => {
    selectItem({ kind: "edit_provider", providerId: provider.id });
  };

  const selectItem = (next: StudioSelection) => {
    setSelection(next);
    setMobileDetailOpen(true);
  };

  const handleToggleSingleModel = async (
    provider: ExternalProviderConfig,
    modelId: string,
  ) => {
    const nextModels = provider.models.map((m) =>
      m.id === modelId ? { ...m, enabled: !m.enabled } : m,
    );
    await onUpsertProvider({
      id: provider.id,
      name: provider.name,
      preset: provider.preset,
      protocol: provider.protocol,
      base_url: provider.base_url,
      api_key: null,
      clear_api_key: false,
      enabled: provider.enabled,
      models: nextModels,
    });
  };

  const handleRemoveUnavailableModels = async (
    provider: ExternalProviderConfig,
  ) => {
    const nextModels = provider.models.filter((m) => m.available !== false);
    await onUpsertProvider({
      id: provider.id,
      name: provider.name,
      preset: provider.preset,
      protocol: provider.protocol,
      base_url: provider.base_url,
      api_key: null,
      clear_api_key: false,
      enabled: provider.enabled,
      models: nextModels,
    });
  };

  const isProviderEditing =
    selection.kind === "edit_provider" || selection.kind === "add_provider";

  const cancelProviderEdit = () => {
    if (selection.kind === "edit_provider" && selectedProvider) {
      selectItem({ kind: "provider", providerId: selectedProvider.id });
    } else if (selection.kind === "add_provider") {
      setSelection(
        providers.length > 0
          ? { kind: "provider", providerId: providers[0].id }
          : { kind: "policy" },
      );
      setMobileDetailOpen(false);
    }
  };

  // Breadcrumb & mobile detail titles
  const detailGroup =
    selection.kind === "local" ||
    selection.kind === "catalog" ||
    selection.kind === "custom_catalog"
      ? "Local"
      : "External";
  const detailTitle =
    selection.kind === "local"
      ? "Installed & Runtime"
      : selection.kind === "catalog"
        ? "Model Catalog"
        : selection.kind === "custom_catalog"
          ? "Custom Catalog"
          : selection.kind === "policy"
            ? "Routing & Privacy"
            : selection.kind === "add_provider"
              ? "New Provider"
              : (selectedProvider?.name ?? "Provider");

  const renderProviderHeaderStatusPill = () => {
    if (selection.kind === "add_provider") {
      return <StatusPill tone="neutral">Draft</StatusPill>;
    }
    if (selection.kind === "edit_provider") {
      return <StatusPill tone="neutral">Editing</StatusPill>;
    }
    if (selection.kind !== "provider" || !selectedProvider) return null;
    if (busyProviderId === selectedProvider.id) {
      return (
        <StatusPill tone="amber" dotColor="bg-amber-400" pulse mono>
          Working…
        </StatusPill>
      );
    }
    if (!selectedProvider.enabled || selectedProvider.status === "disabled") {
      return (
        <StatusPill tone="neutral" dotColor="bg-zinc-500" mono>
          Disabled
        </StatusPill>
      );
    }
    if (selectedProvider.status === "error") {
      return (
        <StatusPill tone="rose" dotColor="bg-rose-400" mono>
          Error
        </StatusPill>
      );
    }
    if (selectedProvider.status === "connected") {
      return (
        <StatusPill tone="emerald" dotColor="bg-emerald-400" pulse mono>
          Online
          {selectedProvider.latency_ms != null
            ? ` · ${selectedProvider.latency_ms} ms`
            : ""}
        </StatusPill>
      );
    }
    return (
      <StatusPill tone="neutral" dotColor="bg-zinc-400" mono>
        Untested
      </StatusPill>
    );
  };

  const renderRailContent = (mode: "desktop" | "mobile") => (
    <div className="flex-1 flex flex-col min-h-0">
      {/* Search */}
      <div
        className={`${
          mode === "mobile" ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
        } border-b border-zinc-800/70 shrink-0`}
      >
        <div className="relative flex items-center">
          <Search
            className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
            aria-hidden="true"
          />
          <input
            type="text"
            value={railSearch}
            onChange={(e) => setRailSearch(e.target.value)}
            placeholder="Filter models or providers…"
            aria-label="Filter models or providers"
            className={`w-full min-w-0 rounded-full bg-zinc-950/80 border border-zinc-800 pl-8 pr-7 ${
              mode === "mobile" ? "h-9" : "h-8"
            } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
          />
          {railSearch && (
            <button
              type="button"
              onClick={() => setRailSearch("")}
              aria-label="Clear filter"
              className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>
      </div>

      {/* Rail Groups */}
      <div className="flex-1 overflow-y-auto p-2.5 space-y-4">
        {/* GROUP 1: LOCAL (Primary) */}
        <div className="space-y-1">
          <div className="px-2 pb-1 flex items-center justify-between gap-2">
            <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
              Local
            </span>
            <span className="inline-flex items-center gap-1.5 text-[0.625rem] font-mono text-zinc-400">
              <StatusDot
                tone={
                  sup.state === "ready"
                    ? "emerald"
                    : sup.state === "error"
                      ? "rose"
                      : "neutral"
                }
                pulse={sup.state === "ready"}
              />
              {hw.recommended_backend}
            </span>
          </div>

          <button
            type="button"
            onClick={() => selectItem({ kind: "local" })}
            className={`w-full text-left px-2.5 py-2 rounded-xl border transition flex items-center justify-between gap-2 ${
              selection.kind === "local" && mode === "desktop"
                ? "bg-violet-500/15 border-violet-400/35"
                : "border-transparent hover:bg-zinc-900/80"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <Cpu
                className={`h-3.5 w-3.5 shrink-0 ${
                  selection.kind === "local" && mode === "desktop"
                    ? "text-violet-300"
                    : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0">
                <div
                  className={`text-xs truncate ${
                    selection.kind === "local" && mode === "desktop"
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Installed &amp; Runtime
                </div>
                <div className="text-[0.6875rem] text-zinc-400 truncate mt-0.5">
                  {loadedModelName
                    ? `${loadedModelName} · ${formatBytes(totalDiskBytes)}`
                    : `${inventory.installed.length} local · ${formatBytes(totalDiskBytes)}`}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              {activeDownloadsCount > 0 ? (
                <span className="font-mono text-[0.625rem] px-1.5 py-0.5 rounded-md bg-violet-500/20 border border-violet-400/35 text-violet-200 animate-pulse">
                  DL
                </span>
              ) : (
                <span className="font-mono text-[0.625rem] px-1.5 py-0.5 rounded-md bg-zinc-900 border border-zinc-800 text-zinc-400">
                  {inventory.installed.length}
                </span>
              )}
              {mode === "mobile" && (
                <ChevronRight
                  className="h-3.5 w-3.5 text-zinc-500"
                  aria-hidden="true"
                />
              )}
            </div>
          </button>

          <button
            type="button"
            onClick={() => selectItem({ kind: "catalog" })}
            className={`w-full text-left px-2.5 py-2 rounded-xl border transition flex items-center justify-between gap-2 ${
              selection.kind === "catalog" && mode === "desktop"
                ? "bg-violet-500/15 border-violet-400/35"
                : "border-transparent hover:bg-zinc-900/80"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <HardDriveDownload
                className={`h-3.5 w-3.5 shrink-0 ${
                  selection.kind === "catalog" && mode === "desktop"
                    ? "text-violet-300"
                    : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0">
                <div
                  className={`text-xs truncate ${
                    selection.kind === "catalog" && mode === "desktop"
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Model Catalog
                </div>
                <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5">
                  {inventory.catalog.length} curated
                  {lanAvailableCount > 0
                    ? ` · ${lanAvailableCount} on LAN`
                    : ""}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              <span className="font-mono text-[0.625rem] px-1.5 py-0.5 rounded-md bg-zinc-900 border border-zinc-800 text-zinc-400">
                {inventory.catalog.length}
              </span>
              {mode === "mobile" && (
                <ChevronRight
                  className="h-3.5 w-3.5 text-zinc-500"
                  aria-hidden="true"
                />
              )}
            </div>
          </button>

          {/* Custom Catalog list item (at the bottom of Local, synced across mesh) */}
          <button
            type="button"
            onClick={() => selectItem({ kind: "custom_catalog" })}
            className={`w-full text-left px-2.5 py-2 rounded-xl border transition flex items-center justify-between gap-2 ${
              selection.kind === "custom_catalog" && mode === "desktop"
                ? "bg-violet-500/15 border-violet-400/35"
                : "border-transparent hover:bg-zinc-900/80"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <PackagePlus
                className={`h-3.5 w-3.5 shrink-0 ${
                  selection.kind === "custom_catalog" && mode === "desktop"
                    ? "text-violet-300"
                    : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0">
                <div
                  className={`text-xs truncate ${
                    selection.kind === "custom_catalog" && mode === "desktop"
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Custom Catalog
                </div>
                <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5">
                  {compatibleCustomCount > 0
                    ? `${compatibleCustomCount} custom${
                        customLanAvailableCount > 0
                          ? ` · ${customLanAvailableCount} on LAN`
                          : " · mesh-synced"
                      }`
                    : isAndroid
                      ? "LiteRT URLs & files"
                      : "GGUF URLs & files"}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-1 shrink-0">
              {compatibleCustomCount > 0 && (
                <span className="font-mono text-[0.625rem] px-1.5 py-0.5 rounded-md bg-zinc-900 border border-zinc-800 text-zinc-400">
                  {compatibleCustomCount}
                </span>
              )}
              {mode === "mobile" && (
                <ChevronRight
                  className="h-3.5 w-3.5 text-zinc-500"
                  aria-hidden="true"
                />
              )}
            </div>
          </button>
        </div>

        <div className="border-t border-zinc-800/80" />

        {/* GROUP 2: EXTERNAL PROVIDERS (Local-first guardrail) */}
        <div className="space-y-1">
          <div className="px-2 pb-1 flex items-center justify-between gap-2">
            <span className="text-[0.625rem] font-semibold uppercase tracking-wider text-zinc-400">
              External Providers
            </span>
            <MetaTag tone="violet">Local-first</MetaTag>
          </div>

          {/* Routing & Privacy Policy row (always first under External Providers) */}
          <button
            type="button"
            onClick={() => selectItem({ kind: "policy" })}
            className={`w-full text-left px-2.5 py-2 rounded-xl border transition flex items-center justify-between gap-2 ${
              selection.kind === "policy" && mode === "desktop"
                ? "bg-violet-500/15 border-violet-400/35"
                : "border-transparent hover:bg-zinc-900/80"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <ShieldCheck
                className={`h-3.5 w-3.5 shrink-0 ${
                  selection.kind === "policy" && mode === "desktop"
                    ? "text-violet-300"
                    : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0">
                <div
                  className={`text-xs truncate ${
                    selection.kind === "policy" && mode === "desktop"
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Routing &amp; Privacy
                </div>
                <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5">
                  {policy.routing_mode === "explicit"
                    ? "Explicit only"
                    : "Overflow fallback"}{" "}
                  · LAN {policy.share_with_lan ? "On" : "Off"}
                </div>
              </div>
            </div>
            {mode === "mobile" && (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                aria-hidden="true"
              />
            )}
          </button>

          {filteredProviders.length === 0 && railSearch.trim() !== "" && (
            <div className="px-2.5 py-2 text-[0.6875rem] text-zinc-500">
              No providers match "{railSearch}".
            </div>
          )}

          {filteredProviders.map((provider) => {
            const isSelected =
              (selection.kind === "provider" ||
                selection.kind === "edit_provider") &&
              selection.providerId === provider.id &&
              mode === "desktop";
            const exposedCount = provider.models.filter(
              (m) => m.enabled && m.available !== false,
            ).length;
            const dotTone = !provider.enabled
              ? "neutral"
              : provider.status === "error"
                ? "rose"
                : provider.status === "connected"
                  ? "emerald"
                  : "neutral";

            return (
              <div
                key={provider.id}
                className={`w-full rounded-xl border transition flex items-center justify-between gap-2 ${
                  isSelected
                    ? "bg-violet-500/15 border-violet-400/35"
                    : "border-transparent hover:bg-zinc-900/80"
                }`}
              >
                <button
                  type="button"
                  onClick={() =>
                    selectItem({ kind: "provider", providerId: provider.id })
                  }
                  className="flex-1 min-w-0 text-left pl-2.5 py-2 flex items-center gap-2"
                >
                  <Cloud
                    className={`h-3.5 w-3.5 shrink-0 ${
                      isSelected
                        ? "text-violet-300"
                        : provider.enabled
                          ? "text-zinc-400"
                          : "text-zinc-500"
                    }`}
                    aria-hidden="true"
                  />
                  <div className="min-w-0">
                    <div
                      className={`text-xs truncate ${
                        isSelected
                          ? "font-semibold text-violet-100"
                          : provider.enabled
                            ? "font-medium text-zinc-200"
                            : "font-medium text-zinc-400"
                      }`}
                    >
                      {provider.name}
                    </div>
                    <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5">
                      {provider.enabled
                        ? `${protocolLabel(provider.protocol)} · ${exposedCount} exposed`
                        : `${protocolLabel(provider.protocol)} · Off`}
                    </div>
                  </div>
                </button>
                <div className="flex items-center gap-1.5 shrink-0 pr-2.5">
                  <StatusDot
                    tone={dotTone}
                    pulse={
                      provider.enabled && provider.status === "connected"
                    }
                  />
                  <Switch
                    size="sm"
                    checked={provider.enabled}
                    disabled={busyProviderId === provider.id}
                    label={`Toggle ${provider.name}`}
                    onChange={(next) =>
                      void onToggleProvider(provider.id, next)
                    }
                  />
                  {mode === "mobile" && (
                    <ChevronRight
                      className="h-3.5 w-3.5 text-zinc-500"
                      aria-hidden="true"
                    />
                  )}
                </div>
              </div>
            );
          })}

          {/* Add Provider list item (always at the end of External Providers) */}
          <button
            type="button"
            onClick={() => openAddProvider("anthropic")}
            className={`w-full text-left px-2.5 py-2 rounded-xl border transition flex items-center justify-between gap-2 ${
              selection.kind === "add_provider" && mode === "desktop"
                ? "bg-violet-500/15 border-violet-400/35"
                : "border-transparent hover:bg-zinc-900/80"
            }`}
          >
            <div className="flex items-center gap-2 min-w-0">
              <Plus
                className={`h-3.5 w-3.5 shrink-0 ${
                  selection.kind === "add_provider" && mode === "desktop"
                    ? "text-violet-300"
                    : "text-zinc-400"
                }`}
                aria-hidden="true"
              />
              <div className="min-w-0">
                <div
                  className={`text-xs truncate ${
                    selection.kind === "add_provider" && mode === "desktop"
                      ? "font-semibold text-violet-100"
                      : "font-medium text-zinc-200"
                  }`}
                >
                  Add Provider
                </div>
                <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5">
                  {providers.length === 0
                    ? "Running 100% locally"
                    : "Connect API or endpoint"}
                </div>
              </div>
            </div>
            {mode === "mobile" && (
              <ChevronRight
                className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                aria-hidden="true"
              />
            )}
          </button>
        </div>
      </div>
    </div>
  );

  const renderComputePill = () => {
    if (!isDeviceComputing) return null;
    return (
      <button
        type="button"
        onClick={() =>
          onSetSection?.(isServingRemoteCompute ? "mesh" : "orchestrate")
        }
        className="inline-flex items-center gap-1.5 px-2 py-1 rounded-full border border-violet-400/35 bg-violet-500/15 text-violet-200 text-[0.6875rem] font-mono shrink-0"
      >
        <StatusDot tone="violet" pulse />
        {isServingRemoteCompute ? "Serving" : "Active"}
      </button>
    );
  };

  return (
    <div
      ref={containerRef}
      className={`flex-1 flex min-w-0 min-h-0 overflow-hidden bg-zinc-950 ${
        isResizingRail ? "select-none cursor-col-resize" : ""
      }`}
    >
      {/* 1. DESKTOP RESIZABLE STUDIO RAIL */}
      {railOpen && (
        <>
          <aside
            style={{ width: `${railWidth}px` }}
            className="hidden lg:flex shrink-0 bg-zinc-900/35 flex-col min-w-0 min-h-0"
          >
            {renderRailContent("desktop")}
          </aside>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize models panel"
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

      {/* 2. MOBILE RAIL VIEW (when mobileDetailOpen === false) */}
      <div
        className={`flex-1 flex-col min-w-0 min-h-0 lg:hidden ${
          mobileDetailOpen ? "hidden" : "flex"
        }`}
      >
        <header className="safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            {onOpenMobileNav && (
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
            <div className="min-w-0">
              <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                Models
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate">
                {loadedModelName ?? `${inventory.installed.length} local`} ·{" "}
                {providers.filter((p) => p.enabled).length} external
              </div>
            </div>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {renderComputePill()}
          </div>
        </header>

        {renderRailContent("mobile")}
      </div>

      {/* 3. MAIN DETAIL WORKSPACE */}
      <div
        className={`flex-1 flex-col min-w-0 min-h-0 ${
          mobileDetailOpen ? "flex" : "hidden lg:flex"
        }`}
      >
        {/* Mobile Detail Header (Navigation-only, mirrors Automate) */}
        <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <button
              type="button"
              onClick={() => {
                if (selection.kind === "edit_provider") {
                  cancelProviderEdit();
                } else {
                  setMobileDetailOpen(false);
                }
              }}
              aria-label={
                selection.kind === "edit_provider"
                  ? "Cancel editing"
                  : "Back to Models list"
              }
              className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
            >
              <ArrowLeft className="h-5 w-5" aria-hidden="true" />
            </button>
            <div className="min-w-0">
              <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                {detailTitle}
              </div>
              <div className="text-[0.6875rem] text-zinc-400 truncate">
                Models / {detailGroup}
              </div>
            </div>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {renderProviderHeaderStatusPill()}
          </div>
        </header>

        {/* Desktop Compact h-12 Studio Header (Navigation-only) */}
        <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            <button
              type="button"
              onClick={() => setRailOpen((v) => !v)}
              aria-label={railOpen ? "Hide models rail" : "Show models rail"}
              title={railOpen ? "Hide models rail" : "Show models rail"}
              className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
            >
              {railOpen ? (
                <ChevronFirst className="h-3.5 w-3.5" aria-hidden="true" />
              ) : (
                <ChevronLast className="h-3.5 w-3.5" aria-hidden="true" />
              )}
            </button>
            <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
              <HardDriveDownload
                className="h-3.5 w-3.5 text-violet-400"
                aria-hidden="true"
              />
              <span>Models</span>
            </span>
            <span className="text-zinc-600 text-xs shrink-0">/</span>
            <span className="text-xs text-zinc-400 shrink-0">{detailGroup}</span>
            <span className="text-zinc-600 text-xs shrink-0">/</span>
            <h1 className="text-sm font-semibold text-zinc-100 truncate">
              {detailTitle}
            </h1>
          </div>

          <div className="flex items-center gap-2 shrink-0">
            {selection.kind === "custom_catalog" && (
              <StatusPill tone="emerald" bordered>
                <StatusDot tone="emerald" />
                Mesh Synced
              </StatusPill>
            )}

            {selection.kind === "policy" && (
              <StatusPill tone="violet" bordered>
                <ShieldCheck className="h-3 w-3" aria-hidden="true" />
                Local-first
              </StatusPill>
            )}

            {renderProviderHeaderStatusPill()}
          </div>
        </header>

        {/* Scrollable Detail Canvas */}
        <div className="flex-1 overflow-y-auto min-h-0 px-4 sm:px-6 py-5 safe-bottom">
          {selection.kind === "local" && (
            <LocalRuntimePane
              inventory={inventory}
              sup={sup}
              isModelBusy={isModelBusy}
              copiedDeviceField={copiedDeviceField}
              searchQuery={railSearch}
              onCopyDeviceField={onCopyDeviceField}
              onLoadModel={onLoadModel}
              onUnloadModel={onUnloadModel}
              onUpdateInferenceSettings={onUpdateInferenceSettings}
              onSetModelContextOverride={onSetModelContextOverride}
              onUpdateEngineConfig={onUpdateEngineConfig}
              onSetModelInferenceOverride={onSetModelInferenceOverride}
              onOpenRuntimeSettings={onOpenRuntimeSettings}
              onDeleteModel={onDeleteModel}
              onCatalogDownload={onCatalogDownload}
              onCancelDownload={onCancelDownload}
              onOpenChat={onOpenChat}
              onOpenCatalog={() => selectItem({ kind: "catalog" })}
              onOpenCustomCatalog={() => selectItem({ kind: "custom_catalog" })}
            />
          )}

          {selection.kind === "catalog" && (
            <LocalCatalogPane
              inventory={inventory}
              catalogFilter={catalogFilter}
              searchQuery={railSearch}
              onSetCatalogFilter={setCatalogFilter}
              onCatalogDownload={onCatalogDownload}
            />
          )}

          {selection.kind === "custom_catalog" && (
            <CustomCatalogPane
              inventory={inventory}
              isAndroid={isAndroid}
              isModelBusy={isModelBusy}
              searchQuery={railSearch}
              customUrl={customUrl}
              customName={customName}
              customSha256={customSha256}
              localGgufPath={localGgufPath}
              onSetCustomUrl={onSetCustomUrl}
              onSetCustomName={onSetCustomName}
              onSetCustomSha256={onSetCustomSha256}
              onSetLocalGgufPath={onSetLocalGgufPath}
              onCustomDownload={onCustomDownload}
              onImportLocal={onImportLocal}
              onPickAndImportLocal={onPickAndImportLocal}
              onCustomCatalogDownload={onCustomCatalogDownload}
              onDeleteCustomCatalogEntry={onDeleteCustomCatalogEntry}
            />
          )}

          {(selection.kind === "provider" ||
            selection.kind === "edit_provider" ||
            selection.kind === "add_provider") &&
            (selection.kind === "add_provider" || selectedProvider ? (
              <ProviderDetailPane
                mode={
                  selection.kind === "add_provider"
                    ? "create"
                    : selection.kind === "edit_provider"
                      ? "edit"
                      : "view"
                }
                provider={
                  selection.kind === "add_provider" ? null : selectedProvider
                }
                initialPresetId={
                  selection.kind === "add_provider"
                    ? selection.presetId
                    : selectedProvider?.preset
                }
                isBusy={
                  selectedProvider != null &&
                  busyProviderId === selectedProvider.id
                }
                formId="provider-editor-form"
                onEdit={openEditProvider}
                onCancel={cancelProviderEdit}
                onTest={onTestProvider}
                onToggle={onToggleProvider}
                onDelete={onDeleteProvider}
                onToggleSingleModel={handleToggleSingleModel}
                onRemoveUnavailableModels={handleRemoveUnavailableModels}
                onUpsertProvider={onUpsertProvider}
                onTestDraft={onTestDraft}
                onSaved={(saved) => {
                  selectItem({ kind: "provider", providerId: saved.id });
                }}
                onSavingChange={setIsSavingProvider}
              />
            ) : (
              <div className="max-w-3xl mx-auto rounded-2xl border border-zinc-800 bg-zinc-900/50 p-8 text-center space-y-2">
                <Cloud
                  className="h-6 w-6 text-zinc-500 mx-auto"
                  aria-hidden="true"
                />
                <p className="text-xs text-zinc-400">
                  Select a provider from the rail or add a new one.
                </p>
              </div>
            ))}

          {selection.kind === "policy" && (
            <ExternalPolicyPane
              providers={providers}
              policy={policy}
              isTestingAll={isTestingAll}
              onUpdatePolicy={onUpdatePolicy}
              onTestAllProviders={onTestAllProviders}
              onAddProvider={openAddProvider}
            />
          )}
        </div>

        {/* Mobile Sticky Save / Cancel Footer (only visible on < sm when editing/creating) */}
        {isProviderEditing && (
          <div className="sm:hidden border-t border-zinc-800/80 bg-zinc-950/95 backdrop-blur px-4 pt-3 safe-bottom flex items-center gap-2.5 shrink-0">
            <button
              type="button"
              onClick={cancelProviderEdit}
              className="flex-1 h-10 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
            >
              Cancel
            </button>
            <button
              type="submit"
              form="provider-editor-form"
              disabled={isSavingProvider}
              className="flex-[1.6] inline-flex items-center justify-center gap-1.5 h-10 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-semibold transition"
            >
              {isSavingProvider && (
                <Loader2
                  className="h-3.5 w-3.5 animate-spin"
                  aria-hidden="true"
                />
              )}
              {selection.kind === "add_provider"
                ? "Save Provider"
                : "Save Changes"}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
