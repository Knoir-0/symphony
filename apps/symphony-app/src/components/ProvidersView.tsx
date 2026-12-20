import { useEffect, useState, type FormEvent } from "react";
import {
  AlertCircle,
  ChevronDown,
  ChevronRight,
  Cloud,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import type {
  ExternalProviderConfig,
  ExternalProviderModel,
  ExternalProviderPolicy,
  ExternalProviderProtocol,
  ExternalProviderTestResult,
  UpsertExternalProviderRequest,
} from "../types";
import { MetaTag, StatusPill } from "./ui/Badge";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";

interface ProviderPreset {
  id: string;
  name: string;
  protocol: ExternalProviderProtocol;
  baseUrl: string;
  description: string;
}

const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "anthropic",
    name: "Anthropic",
    protocol: "anthropic",
    baseUrl: "https://api.anthropic.com",
    description: "Claude Messages API",
  },
  {
    id: "gemini",
    name: "Google Gemini",
    protocol: "gemini",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta",
    description: "Gemini API",
  },
  {
    id: "openrouter",
    name: "OpenRouter",
    protocol: "open_ai_compatible",
    baseUrl: "https://openrouter.ai/api/v1",
    description: "Multi-provider gateway",
  },
  {
    id: "groq",
    name: "Groq",
    protocol: "open_ai_compatible",
    baseUrl: "https://api.groq.com/openai/v1",
    description: "Low-latency LPU inference",
  },
  {
    id: "custom",
    name: "Custom Endpoint",
    protocol: "open_ai_compatible",
    baseUrl: "http://localhost:11434/v1",
    description: "Ollama, vLLM, LM Studio, LiteLLM",
  },
];

function protocolLabel(protocol: ExternalProviderProtocol): string {
  switch (protocol) {
    case "anthropic":
      return "Anthropic";
    case "gemini":
      return "Gemini";
    case "open_ai_compatible":
      return "OpenAI-Compatible";
  }
}

function formatCtx(ctx?: number | null): string | null {
  if (!ctx || ctx <= 0) return null;
  if (ctx >= 1_000_000) return `${Math.round(ctx / 1_000_000)}M ctx`;
  return `${Math.round(ctx / 1_000)}k ctx`;
}

function InlineSwitch({
  checked,
  disabled,
  label,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  onChange: () => void;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={onChange}
      className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition disabled:opacity-50 ${
        checked
          ? "bg-violet-500 border-violet-400"
          : "bg-zinc-800 border-zinc-700"
      }`}
    >
      <span
        className={`inline-block h-3.5 w-3.5 rounded-full bg-white transition-transform ${
          checked ? "translate-x-4" : "translate-x-0.5"
        }`}
      />
    </button>
  );
}

export interface ProvidersViewProps {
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
}

export function ProvidersView({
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
}: ProvidersViewProps) {
  const [filter, setFilter] = useState<"all" | "active" | "compatible">("all");
  const [policyOpen, setPolicyOpen] = useState(false);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  // Centered Add / Edit Modal state
  const [modalOpen, setModalOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [formPreset, setFormPreset] = useState<string>("anthropic");
  const [formProtocol, setFormProtocol] =
    useState<ExternalProviderProtocol>("anthropic");
  const [formName, setFormName] = useState<string>("Anthropic");
  const [formBaseUrl, setFormBaseUrl] = useState<string>(
    "https://api.anthropic.com",
  );
  const [formApiKey, setFormApiKey] = useState<string>("");
  const [formHasExistingKey, setFormHasExistingKey] = useState<boolean>(false);
  const [formClearKey, setFormClearKey] = useState<boolean>(false);
  const [formShowKey, setFormShowKey] = useState<boolean>(false);
  const [formEnabled, setFormEnabled] = useState<boolean>(true);
  const [formModels, setFormModels] = useState<ExternalProviderModel[]>([]);
  const [modelSearch, setModelSearch] = useState<string>("");
  const [customModelId, setCustomModelId] = useState<string>("");
  const [isSaving, setIsSaving] = useState<boolean>(false);
  const [isTestingDraft, setIsTestingDraft] = useState<boolean>(false);
  const [draftTestResult, setDraftTestResult] =
    useState<ExternalProviderTestResult | null>(null);

  useEffect(() => {
    if (!modalOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setModalOpen(false);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [modalOpen]);

  const activeOnlineCount = providers.filter(
    (p) => p.enabled && p.status === "connected",
  ).length;
  const activeErrorCount = providers.filter(
    (p) => p.enabled && p.status === "error",
  ).length;
  const enabledModelsCount = providers.reduce(
    (sum, p) =>
      sum +
      (p.enabled
        ? p.models.filter((m) => m.enabled && m.available !== false).length
        : 0),
    0,
  );

  const filteredProviders = providers.filter((p) => {
    if (filter === "active") return p.enabled;
    if (filter === "compatible") return p.protocol === "open_ai_compatible";
    return true;
  });

  const openAddModal = (presetId = "anthropic") => {
    const preset =
      PROVIDER_PRESETS.find((p) => p.id === presetId) ?? PROVIDER_PRESETS[0];
    setEditingId(null);
    setFormPreset(preset.id);
    setFormProtocol(preset.protocol);
    setFormName(preset.id === "custom" ? "Custom Endpoint" : preset.name);
    setFormBaseUrl(preset.baseUrl);
    setFormApiKey("");
    setFormHasExistingKey(false);
    setFormClearKey(false);
    setFormShowKey(false);
    setFormEnabled(true);
    setFormModels([]);
    setModelSearch("");
    setCustomModelId("");
    setDraftTestResult(null);
    setModalOpen(true);
  };

  const openEditModal = (provider: ExternalProviderConfig) => {
    setEditingId(provider.id);
    setFormPreset(provider.preset);
    setFormProtocol(provider.protocol);
    setFormName(provider.name);
    setFormBaseUrl(provider.base_url);
    setFormApiKey("");
    setFormHasExistingKey(provider.has_api_key);
    setFormClearKey(false);
    setFormShowKey(false);
    setFormEnabled(provider.enabled);
    setFormModels(provider.models.map((m) => ({ ...m })));
    setModelSearch("");
    setCustomModelId("");
    setDraftTestResult(null);
    setModalOpen(true);
  };

  const applyPresetInModal = (presetId: string) => {
    const preset = PROVIDER_PRESETS.find((p) => p.id === presetId);
    if (!preset) return;
    setFormPreset(preset.id);
    setFormProtocol(preset.protocol);
    setFormName(preset.id === "custom" ? "Custom Endpoint" : preset.name);
    setFormBaseUrl(preset.baseUrl);
    setFormModels([]);
    setModelSearch("");
    setDraftTestResult(null);
  };

  const handleAddCustomModel = () => {
    const trimmed = customModelId.trim();
    if (!trimmed) return;
    if (formModels.some((m) => m.id === trimmed)) {
      setCustomModelId("");
      return;
    }
    setFormModels((prev) => [
      ...prev,
      {
        id: trimmed,
        label: trimmed,
        context_length: null,
        enabled: true,
        supports_vision: false,
        supports_tools: true,
        supports_reasoning: false,
        available: true,
      },
    ]);
    setCustomModelId("");
  };

  const handleTestDraft = async () => {
    setIsTestingDraft(true);
    setDraftTestResult(null);
    try {
      const res = await onTestDraft({
        protocol: formProtocol,
        baseUrl: formBaseUrl,
        apiKey: formApiKey.trim() || null,
        existingProviderId: editingId,
      });
      setDraftTestResult(res);
      if (res.ok && res.discovered_models.length > 0) {
        setFormModels((prev) => {
          const prevById = new Map(prev.map((m) => [m.id, m]));
          const discoveredById = new Map(
            res.discovered_models.map((m) => [m.id, m]),
          );
          const next: ExternalProviderModel[] = [];

          // Keep previously selected models that disappeared from the server, flagged unavailable.
          for (const existing of prev) {
            if (!discoveredById.has(existing.id) && existing.enabled) {
              next.push({ ...existing, available: false });
            }
          }

          // Populate fresh live models, preserving checked state for already-known IDs.
          for (const discovered of res.discovered_models) {
            const existing = prevById.get(discovered.id);
            next.push({
              ...discovered,
              enabled: existing ? existing.enabled : false,
              available: true,
            });
          }

          return next;
        });
      }
    } finally {
      setIsTestingDraft(false);
    }
  };

  const handleSaveModal = async (e: FormEvent) => {
    e.preventDefault();
    if (!formName.trim() || !formBaseUrl.trim()) return;
    setIsSaving(true);
    try {
      const saved = await onUpsertProvider({
        id: editingId,
        name: formName.trim(),
        preset: formPreset,
        protocol: formProtocol,
        base_url: formBaseUrl.trim(),
        api_key: formApiKey.trim() ? formApiKey.trim() : null,
        clear_api_key: formClearKey,
        enabled: formEnabled,
        models: formModels,
      });
      if (saved) {
        setExpandedId(saved.id);
        setModalOpen(false);
      }
    } finally {
      setIsSaving(false);
    }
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

  const unavailableFormModelsCount = formModels.filter(
    (m) => m.available === false,
  ).length;
  const trimmedModelSearch = modelSearch.trim().toLowerCase();
  const visibleFormModels = trimmedModelSearch
    ? formModels.filter(
        (m) =>
          m.id.toLowerCase().includes(trimmedModelSearch) ||
          m.label.toLowerCase().includes(trimmedModelSearch),
      )
    : formModels;

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* 1. HERO STATUS CARD */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 sm:p-5 space-y-3.5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
              <span className="text-[0.6875rem] uppercase tracking-wider font-medium">
                External Inference
              </span>
              <span>·</span>
              <span className="font-mono text-[0.6875rem]">
                {providers.length} configured
              </span>
              <span>·</span>
              <MetaTag tone="violet">
                <ShieldCheck className="h-3 w-3" aria-hidden="true" />
                Local-first
              </MetaTag>
            </div>
            <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100">
              {activeOnlineCount > 0
                ? `${activeOnlineCount} External ${
                    activeOnlineCount === 1 ? "Provider" : "Providers"
                  } Ready`
                : providers.some((p) => p.enabled)
                  ? `${providers.filter((p) => p.enabled).length} External ${
                      providers.filter((p) => p.enabled).length === 1
                        ? "Provider"
                        : "Providers"
                    } Configured`
                  : "Local-Only Mode"}
            </h3>
            <p className="text-xs text-zinc-400">
              {enabledModelsCount} external{" "}
              {enabledModelsCount === 1 ? "model" : "models"} exposed in
              Orchestrate · API keys stored locally and never synced over LAN
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2 shrink-0">
            {activeErrorCount > 0 ? (
              <StatusPill tone="amber" dotColor="bg-amber-400" mono>
                {activeOnlineCount} Online · {activeErrorCount} Error
              </StatusPill>
            ) : activeOnlineCount > 0 ? (
              <StatusPill tone="emerald" dotColor="bg-emerald-400" pulse mono>
                {activeOnlineCount} Online
              </StatusPill>
            ) : (
              <StatusPill tone="neutral" dotColor="bg-zinc-500" mono>
                {providers.filter((p) => p.enabled).length} Enabled
              </StatusPill>
            )}

            {providers.some((p) => p.enabled) && (
              <button
                type="button"
                disabled={isTestingAll}
                onClick={() => void onTestAllProviders()}
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${isTestingAll ? "animate-spin" : ""}`}
                />
                {isTestingAll ? "Testing…" : "Test All"}
              </button>
            )}

            <button
              type="button"
              onClick={() => openAddModal("anthropic")}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              Add Provider
            </button>
          </div>
        </div>

        {/* Collapsible Routing & Privacy Policy Bar */}
        <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
          <button
            type="button"
            onClick={() => setPolicyOpen((v) => !v)}
            className="w-full px-3.5 py-2.5 flex items-center justify-between gap-2 text-left text-xs hover:bg-zinc-900/50 transition"
          >
            <div className="flex items-center gap-2 min-w-0">
              <ShieldCheck className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
              <span className="font-medium text-zinc-200">
                Routing &amp; Privacy Guardrails
              </span>
              <span className="text-[0.6875rem] text-zinc-500 truncate hidden sm:inline">
                ·{" "}
                {policy.routing_mode === "explicit"
                  ? "Explicit selection only"
                  : "Overflow fallback"}{" "}
                · LAN sharing {policy.share_with_lan ? "On" : "Off"}
              </span>
            </div>
            {policyOpen ? (
              <ChevronDown className="h-3.5 w-3.5 text-zinc-400 shrink-0" aria-hidden="true" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5 text-zinc-400 shrink-0" aria-hidden="true" />
            )}
          </button>

          {policyOpen && (
            <div className="px-3.5 pb-3.5 pt-2.5 border-t border-zinc-800/80 space-y-3">
              <div
                role="radiogroup"
                aria-label="External provider routing mode"
                className="grid grid-cols-1 sm:grid-cols-2 gap-2"
              >
                <button
                  type="button"
                  role="radio"
                  aria-checked={policy.routing_mode === "explicit"}
                  onClick={() =>
                    void onUpdatePolicy({ ...policy, routing_mode: "explicit" })
                  }
                  className={`text-left rounded-xl border p-3 transition ${
                    policy.routing_mode === "explicit"
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-900/60 hover:border-zinc-700"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-zinc-100">
                      Explicit Selection Only
                    </span>
                    <span
                      className={`h-2.5 w-2.5 rounded-full border ${
                        policy.routing_mode === "explicit"
                          ? "bg-violet-400 border-violet-300"
                          : "border-zinc-600"
                      }`}
                    />
                  </div>
                  <p className="text-[0.6875rem] text-zinc-400 mt-1">
                    Prompts stay on local / LAN models unless you pick an
                    external model in Orchestrate.
                  </p>
                </button>

                <button
                  type="button"
                  role="radio"
                  aria-checked={policy.routing_mode === "fallback"}
                  onClick={() =>
                    void onUpdatePolicy({ ...policy, routing_mode: "fallback" })
                  }
                  className={`text-left rounded-xl border p-3 transition ${
                    policy.routing_mode === "fallback"
                      ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                      : "border-zinc-800 bg-zinc-900/60 hover:border-zinc-700"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-semibold text-zinc-100">
                      Overflow Fallback
                    </span>
                    <span
                      className={`h-2.5 w-2.5 rounded-full border ${
                        policy.routing_mode === "fallback"
                          ? "bg-violet-400 border-violet-300"
                          : "border-zinc-600"
                      }`}
                    />
                  </div>
                  <p className="text-[0.6875rem] text-zinc-400 mt-1">
                    Allow falling back to an active external provider when local
                    nodes are busy or unavailable.
                  </p>
                </button>
              </div>

              <div className="flex items-center justify-between gap-3 pt-1">
                <div>
                  <div className="text-xs font-medium text-zinc-200">
                    Show external indicator for workspace chats
                  </div>
                  <div className="text-[0.6875rem] text-zinc-500">
                    Highlight when an external API model is active in the
                    composer.
                  </div>
                </div>
                <InlineSwitch
                  checked={policy.confirm_workspace_files}
                  label="Show external indicator for workspace chats"
                  onChange={() =>
                    void onUpdatePolicy({
                      ...policy,
                      confirm_workspace_files: !policy.confirm_workspace_files,
                    })
                  }
                />
              </div>

              <div className="flex items-center justify-between gap-3 pt-2 border-t border-zinc-800/80">
                <div>
                  <div className="text-xs font-medium text-zinc-200">
                    Proxy external providers to paired LAN peers
                  </div>
                  <div className="text-[0.6875rem] text-zinc-500">
                    Disabled by default. API keys never leave this device.
                  </div>
                </div>
                <InlineSwitch
                  checked={policy.share_with_lan}
                  label="Proxy external providers to paired LAN peers"
                  onChange={() =>
                    void onUpdatePolicy({
                      ...policy,
                      share_with_lan: !policy.share_with_lan,
                    })
                  }
                />
              </div>
            </div>
          )}
        </div>
      </div>

      {/* 2. CONFIGURED PROVIDERS (GROUPED QUIET CARD) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2.5">
          <div className="flex items-center gap-2">
            <h3 className="text-xs font-semibold text-zinc-100">
              Configured Providers
            </h3>
            <span className="text-[0.6875rem] font-mono text-zinc-500">
              {filteredProviders.length}
            </span>
          </div>

          <SegmentedControl
            size="sm"
            ariaLabel="Filter providers"
            value={filter}
            onChange={setFilter}
            options={[
              { value: "all", label: "All" },
              { value: "active", label: "Active" },
              { value: "compatible", label: "Compatible" },
            ]}
          />
        </div>

        {filteredProviders.length === 0 ? (
          <div className="p-8 text-center space-y-2.5">
            <div className="h-10 w-10 rounded-xl bg-zinc-950 border border-zinc-800 flex items-center justify-center mx-auto text-zinc-500">
              <Cloud className="h-5 w-5" aria-hidden="true" />
            </div>
            <div className="space-y-1">
              <p className="text-xs font-medium text-zinc-200">
                {providers.length === 0
                  ? "No external providers configured yet"
                  : "No providers match this filter"}
              </p>
              <p className="text-[0.6875rem] text-zinc-500 max-w-sm mx-auto">
                {providers.length === 0
                  ? "Symphony runs 100% locally by default. Add an API provider below whenever you want optional cloud or remote endpoints."
                  : "Switch back to All to see every configured provider."}
              </p>
            </div>
            {providers.length === 0 ? (
              <button
                type="button"
                onClick={() => openAddModal("anthropic")}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                Add Provider
              </button>
            ) : (
              <button
                type="button"
                onClick={() => setFilter("all")}
                className="text-xs text-violet-300 hover:underline"
              >
                Show all providers
              </button>
            )}
          </div>
        ) : (
          filteredProviders.map((provider) => {
            const expanded = expandedId === provider.id;
            const isBusy = busyProviderId === provider.id;
            const activeModels = provider.models.filter((m) => m.enabled).length;

            return (
              <div key={provider.id} className="p-4 space-y-3">
                <div className="flex items-start justify-between gap-3">
                  <button
                    type="button"
                    onClick={() => {
                      setExpandedId(expanded ? null : provider.id);
                      setConfirmDeleteId(null);
                    }}
                    className="flex items-start gap-3 text-left min-w-0 flex-1"
                  >
                    <div
                      className={`h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950 flex items-center justify-center shrink-0 text-xs font-semibold ${
                        provider.status === "error" && provider.enabled
                          ? "text-rose-300"
                          : provider.enabled
                            ? "text-violet-300"
                            : "text-zinc-500"
                      }`}
                    >
                      {provider.name.slice(0, 2).toUpperCase()}
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-sm font-semibold text-zinc-100 truncate">
                          {provider.name}
                        </span>
                        <MetaTag mono>{protocolLabel(provider.protocol)}</MetaTag>
                        {provider.latency_ms != null &&
                          provider.enabled &&
                          provider.status === "connected" && (
                            <span className="text-[0.6875rem] font-mono text-zinc-500">
                              {provider.latency_ms} ms
                            </span>
                          )}
                      </div>
                      <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 mt-0.5 text-[0.6875rem] text-zinc-400 font-mono">
                        <span className="truncate max-w-[240px] sm:max-w-none">
                          {provider.base_url}
                        </span>
                        <span>·</span>
                        <span>
                          {activeModels}/{provider.models.length} models
                        </span>
                        {provider.key_mask ? (
                          <>
                            <span className="hidden sm:inline">·</span>
                            <span className="hidden sm:inline-flex items-center gap-1">
                              <KeyRound className="h-3 w-3" aria-hidden="true" />
                              {provider.key_mask}
                            </span>
                          </>
                        ) : (
                          <>
                            <span className="hidden sm:inline">·</span>
                            <span className="hidden sm:inline">No API key</span>
                          </>
                        )}
                      </div>
                    </div>
                  </button>

                  <div className="flex items-center gap-2.5 shrink-0">
                    <div className="hidden sm:block">
                      {isBusy ? (
                        <StatusPill tone="amber" dotColor="bg-amber-400" pulse mono>
                          Working…
                        </StatusPill>
                      ) : !provider.enabled || provider.status === "disabled" ? (
                        <StatusPill tone="neutral" dotColor="bg-zinc-500" mono>
                          Disabled
                        </StatusPill>
                      ) : provider.status === "error" ? (
                        <StatusPill tone="rose" dotColor="bg-rose-400" mono>
                          Error
                        </StatusPill>
                      ) : provider.status === "connected" ? (
                        <StatusPill
                          tone="emerald"
                          dotColor="bg-emerald-400"
                          pulse
                          mono
                        >
                          Connected
                        </StatusPill>
                      ) : (
                        <StatusPill tone="neutral" dotColor="bg-zinc-400" mono>
                          Untested
                        </StatusPill>
                      )}
                    </div>

                    <InlineSwitch
                      checked={provider.enabled}
                      disabled={isBusy}
                      label={`Toggle ${provider.name}`}
                      onChange={() =>
                        void onToggleProvider(provider.id, !provider.enabled)
                      }
                    />

                    <button
                      type="button"
                      onClick={() => {
                        setExpandedId(expanded ? null : provider.id);
                        setConfirmDeleteId(null);
                      }}
                      aria-label={expanded ? "Collapse details" : "Expand details"}
                      className="text-zinc-400 hover:text-zinc-200 p-1 rounded-lg transition"
                    >
                      {expanded ? (
                        <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                      ) : (
                        <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                    </button>
                  </div>
                </div>

                {provider.status === "error" &&
                  provider.enabled &&
                  provider.last_error && (
                    <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-xs text-rose-200">
                      <span className="inline-flex items-center gap-1.5 min-w-0">
                        <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span className="truncate">{provider.last_error}</span>
                      </span>
                      <button
                        type="button"
                        onClick={() => openEditModal(provider)}
                        className="underline font-medium shrink-0"
                      >
                        Update Key
                      </button>
                    </div>
                  )}

                {expanded && (
                  <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 p-3.5 space-y-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="text-[0.6875rem] uppercase tracking-wider font-medium text-zinc-400">
                        Exposed Models in Orchestrate
                      </span>
                      <span className="text-[0.6875rem] text-zinc-500">
                        Checked models appear in the model picker
                      </span>
                    </div>

                    {provider.models.length === 0 ? (
                      <p className="text-xs text-zinc-500">
                        No models listed yet. Click Test Connection or Edit to
                        fetch models.
                      </p>
                    ) : (
                      <div className="space-y-2">
                        {provider.models.some((m) => m.available === false) && (
                          <div className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-amber-200">
                            <span className="inline-flex items-center gap-1.5">
                              <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                              <span>
                                {
                                  provider.models.filter(
                                    (m) => m.available === false,
                                  ).length
                                }{" "}
                                model(s) no longer listed by this provider
                              </span>
                            </span>
                            <button
                              type="button"
                              disabled={isBusy}
                              onClick={() =>
                                void handleRemoveUnavailableModels(provider)
                              }
                              className="underline font-medium hover:text-amber-100 disabled:opacity-50"
                            >
                              Remove unavailable
                            </button>
                          </div>
                        )}
                        <div className="space-y-1.5 max-h-64 overflow-y-auto pr-0.5">
                          {provider.models.map((model) => {
                            const ctxLabel = formatCtx(model.context_length);
                            const isUnavailable = model.available === false;
                            return (
                              <label
                                key={model.id}
                                className={`flex flex-wrap items-center justify-between gap-2 px-2.5 py-2 rounded-lg border cursor-pointer transition ${
                                  isUnavailable
                                    ? "border-amber-500/35 bg-amber-500/5"
                                    : model.enabled
                                      ? "border-violet-500/35 bg-zinc-900"
                                      : "border-zinc-800 bg-zinc-900/60"
                                }`}
                              >
                                <div className="flex items-center gap-2.5 min-w-0 flex-1">
                                  <input
                                    type="checkbox"
                                    checked={model.enabled}
                                    disabled={isBusy || isUnavailable}
                                    onChange={() =>
                                      void handleToggleSingleModel(
                                        provider,
                                        model.id,
                                      )
                                    }
                                    className="accent-violet-500 rounded"
                                  />
                                  <span
                                    className={`text-xs font-medium truncate ${
                                      isUnavailable
                                        ? "text-zinc-400 line-through"
                                        : "text-zinc-100"
                                    }`}
                                  >
                                    {model.label}
                                  </span>
                                  {model.label !== model.id && (
                                    <span className="text-[0.6875rem] font-mono text-zinc-500 truncate hidden sm:inline">
                                      {model.id}
                                    </span>
                                  )}
                                </div>
                                <div className="flex flex-wrap items-center gap-1 shrink-0">
                                  {isUnavailable && (
                                    <MetaTag tone="amber">Unavailable</MetaTag>
                                  )}
                                  {ctxLabel && (
                                    <MetaTag mono>{ctxLabel}</MetaTag>
                                  )}
                                  {model.supports_vision && (
                                    <MetaTag tone="violet">Vision</MetaTag>
                                  )}
                                  {model.supports_reasoning && (
                                    <MetaTag tone="emerald">Reasoning</MetaTag>
                                  )}
                                </div>
                              </label>
                            );
                          })}
                        </div>
                      </div>
                    )}

                    <div className="pt-2 border-t border-zinc-800/80 flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => void onTestProvider(provider.id)}
                          className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
                        >
                          <RefreshCw
                            className={`h-3.5 w-3.5 ${
                              isBusy ? "animate-spin" : ""
                            }`}
                          />
                          Test Connection
                        </button>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => openEditModal(provider)}
                          className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
                        >
                          <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                          Edit
                        </button>
                      </div>

                      {confirmDeleteId === provider.id ? (
                        <InlineConfirm
                          prompt="Remove key & config?"
                          confirmLabel="Confirm Delete"
                          busy={isBusy}
                          onConfirm={() => {
                            void onDeleteProvider(provider.id).then(() => {
                              setConfirmDeleteId(null);
                              if (expandedId === provider.id) {
                                setExpandedId(null);
                              }
                            });
                          }}
                          onCancel={() => setConfirmDeleteId(null)}
                        />
                      ) : (
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => setConfirmDeleteId(provider.id)}
                          className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 disabled:opacity-50 text-rose-200 text-xs font-medium transition"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          Remove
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

      {/* 3. QUICK-ADD PRESETS CARD */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3">
        <div>
          <h3 className="text-xs font-semibold text-zinc-100">
            Quick-Add Provider
          </h3>
          <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
            Choose a preset or connect any OpenAI-compatible server (Ollama,
            vLLM, LiteLLM).
          </p>
        </div>

        <div className="grid grid-cols-1 sm:grid-cols-2 md:grid-cols-3 gap-2">
          {PROVIDER_PRESETS.map((preset) => (
            <button
              key={preset.id}
              type="button"
              onClick={() => openAddModal(preset.id)}
              className="text-left rounded-xl border border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80 p-3 transition flex flex-col justify-between gap-1.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-zinc-100">
                  {preset.name}
                </span>
                <Plus className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
              </div>
              <span className="text-[0.6875rem] text-zinc-400 leading-snug">
                {preset.description}
              </span>
            </button>
          ))}
        </div>
      </div>

      {/* 4. CENTERED ADD / EDIT PROVIDER MODAL */}
      {modalOpen && (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="provider-modal-title"
          className="fixed inset-0 z-50 flex items-center justify-center p-3 sm:p-6 bg-black/60 backdrop-blur-[2px]"
          onClick={(e) => {
            if (e.target === e.currentTarget) setModalOpen(false);
          }}
        >
          <form
            onSubmit={handleSaveModal}
            className="w-full max-w-lg max-h-[86dvh] rounded-2xl border border-zinc-700/90 bg-zinc-900 shadow-2xl flex flex-col overflow-hidden"
          >
            {/* Modal Header */}
            <div className="px-5 py-4 border-b border-zinc-800/80 flex items-center justify-between gap-3 shrink-0">
              <div>
                <h3
                  id="provider-modal-title"
                  className="text-sm font-semibold text-zinc-100"
                >
                  {editingId ? "Edit Provider" : "Add External Provider"}
                </h3>
                <p className="text-[0.6875rem] text-zinc-400 mt-0.5">
                  API keys stay stored locally on this device.
                </p>
              </div>
              <button
                type="button"
                onClick={() => setModalOpen(false)}
                aria-label="Close modal"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 flex items-center justify-center transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            {/* Modal Body */}
            <div className="p-5 space-y-4 overflow-y-auto flex-1">
              {!editingId && (
                <div className="space-y-1.5">
                  <span className="text-[0.6875rem] font-medium text-zinc-300">
                    Provider Preset
                  </span>
                  <div className="grid grid-cols-3 gap-1.5">
                    {PROVIDER_PRESETS.map((preset) => (
                      <button
                        key={preset.id}
                        type="button"
                        onClick={() => applyPresetInModal(preset.id)}
                        className={`px-2 py-1.5 rounded-lg border text-[0.6875rem] transition truncate ${
                          formPreset === preset.id
                            ? "bg-violet-500/20 border-violet-400/40 text-violet-200 font-semibold"
                            : "border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 font-medium"
                        }`}
                      >
                        {preset.name}
                      </button>
                    ))}
                  </div>
                </div>
              )}

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="space-y-1.5">
                  <label
                    htmlFor="provider-name"
                    className="text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Display Name
                  </label>
                  <input
                    id="provider-name"
                    type="text"
                    required
                    value={formName}
                    onChange={(e) => setFormName(e.target.value)}
                    placeholder="e.g. Anthropic"
                    className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                </div>

                <div className="space-y-1.5">
                  <label
                    htmlFor="provider-protocol"
                    className="text-[0.6875rem] font-medium text-zinc-300"
                  >
                    Protocol
                  </label>
                  <select
                    id="provider-protocol"
                    value={formProtocol}
                    onChange={(e) =>
                      setFormProtocol(e.target.value as ExternalProviderProtocol)
                    }
                    className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  >
                    <option value="anthropic">Anthropic</option>
                    <option value="gemini">Google Gemini</option>
                    <option value="open_ai_compatible">OpenAI-Compatible</option>
                  </select>
                </div>
              </div>

              <div className="space-y-1.5">
                <label
                  htmlFor="provider-base-url"
                  className="text-[0.6875rem] font-medium text-zinc-300"
                >
                  Base URL
                </label>
                <input
                  id="provider-base-url"
                  type="url"
                  required
                  value={formBaseUrl}
                  onChange={(e) => setFormBaseUrl(e.target.value)}
                  placeholder="https://api.anthropic.com"
                  className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <label
                    htmlFor="provider-api-key"
                    className="text-[0.6875rem] font-medium text-zinc-300"
                  >
                    API Key
                  </label>
                  <span
                    id="provider-api-key-help"
                    className="text-[0.625rem] text-zinc-500"
                  >
                    {formHasExistingKey && !formClearKey
                      ? "Leave blank to keep existing key"
                      : formProtocol === "open_ai_compatible"
                        ? "Optional for local servers"
                        : "Stored locally (0600)"}
                  </span>
                </div>
                <div className="relative">
                  <input
                    id="provider-api-key"
                    type={formShowKey ? "text" : "password"}
                    aria-describedby="provider-api-key-help"
                    value={formApiKey}
                    onChange={(e) => {
                      setFormApiKey(e.target.value);
                      if (e.target.value) setFormClearKey(false);
                    }}
                    placeholder={
                      formHasExistingKey && !formClearKey
                        ? "•••••••••••••••• (unchanged)"
                        : "sk-..."
                    }
                    className="w-full rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-2 pr-9 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                  <button
                    type="button"
                    onClick={() => setFormShowKey((v) => !v)}
                    aria-label={formShowKey ? "Hide API key" : "Show API key"}
                    className="absolute right-2.5 top-2 text-zinc-400 hover:text-zinc-200"
                  >
                    {formShowKey ? (
                      <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
                    ) : (
                      <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                  </button>
                </div>
                {formHasExistingKey && !formApiKey && (
                  <label className="inline-flex items-center gap-1.5 text-[0.6875rem] text-zinc-400 cursor-pointer pt-0.5">
                    <input
                      type="checkbox"
                      checked={formClearKey}
                      onChange={(e) => setFormClearKey(e.target.checked)}
                      className="accent-rose-500 rounded"
                    />
                    Clear stored API key
                  </label>
                )}
              </div>

              {/* Test & Fetch Bar */}
              <div className="rounded-xl border border-zinc-800 bg-zinc-950/60 p-3 flex flex-wrap items-center justify-between gap-2">
                <div
                  role="status"
                  aria-live="polite"
                  className="text-[0.6875rem] text-zinc-400 min-w-0 flex-1"
                >
                  {isTestingDraft ? (
                    <span>Verifying endpoint &amp; fetching models…</span>
                  ) : draftTestResult ? (
                    draftTestResult.ok ? (
                      <span className="text-emerald-300 font-medium">
                        Verified in {draftTestResult.latency_ms} ms ·{" "}
                        {draftTestResult.discovered_models.length} tool-calling{" "}
                        {draftTestResult.discovered_models.length === 1
                          ? "model"
                          : "models"}
                      </span>
                    ) : (
                      <span className="text-rose-300">
                        {draftTestResult.error || "Connection test failed"}
                      </span>
                    )
                  ) : (
                    <span>
                      Verify credentials and fetch available tool-calling models.
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  disabled={isTestingDraft || !formBaseUrl.trim()}
                  onClick={() => void handleTestDraft()}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition shrink-0"
                >
                  <RefreshCw
                    className={`h-3.5 w-3.5 ${
                      isTestingDraft ? "animate-spin" : ""
                    }`}
                  />
                  Test &amp; Fetch
                </button>
              </div>

              {/* Models Selection */}
              <div className="space-y-2">
                <div className="flex flex-wrap items-center justify-between gap-1">
                  <div className="flex items-center gap-2">
                    <span className="text-[0.6875rem] font-medium text-zinc-300">
                      Models to Expose
                    </span>
                    <span className="text-[0.625rem] text-zinc-500">
                      Tool-calling models only
                    </span>
                  </div>
                  <span className="text-[0.625rem] font-mono text-zinc-500">
                    {
                      formModels.filter(
                        (m) => m.enabled && m.available !== false,
                      ).length
                    }{" "}
                    selected
                  </span>
                </div>

                {unavailableFormModelsCount > 0 && (
                  <div className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-amber-200">
                    <span className="inline-flex items-center gap-1.5">
                      <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                      <span>
                        {unavailableFormModelsCount} model(s) no longer listed
                        by this provider
                      </span>
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        setFormModels((prev) =>
                          prev.filter((m) => m.available !== false),
                        )
                      }
                      className="underline font-medium hover:text-amber-100"
                    >
                      Remove unavailable
                    </button>
                  </div>
                )}

                {formModels.length > 6 && (
                  <>
                    <label htmlFor="provider-model-search" className="sr-only">
                      Filter fetched models
                    </label>
                    <input
                      id="provider-model-search"
                      type="text"
                      value={modelSearch}
                      onChange={(e) => setModelSearch(e.target.value)}
                      placeholder="Filter fetched models…"
                      className="w-full rounded-lg bg-zinc-950 border border-zinc-800 px-3 py-1.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                  </>
                )}

                {formModels.length === 0 ? (
                  <div className="rounded-xl border border-dashed border-zinc-800 bg-zinc-950/50 px-3 py-4 text-center text-[0.6875rem] text-zinc-400">
                    Click <strong className="text-zinc-200">Test &amp; Fetch</strong>{" "}
                    after entering your API key to load available tool-calling
                    models.
                  </div>
                ) : (
                  <div className="space-y-1.5 max-h-48 overflow-y-auto pr-0.5">
                    {visibleFormModels.map((model) => {
                      const ctxLabel = formatCtx(model.context_length);
                      const isUnavailable = model.available === false;
                      return (
                        <div
                          key={model.id}
                          className={`flex flex-wrap items-center justify-between gap-2 px-3 py-2 rounded-lg border ${
                            isUnavailable
                              ? "border-amber-500/35 bg-amber-500/5"
                              : "border-zinc-800 bg-zinc-950"
                          }`}
                        >
                          <label className="flex items-center gap-2.5 min-w-0 flex-1 cursor-pointer">
                            <input
                              type="checkbox"
                              checked={model.enabled}
                              disabled={isUnavailable}
                              onChange={() =>
                                setFormModels((prev) =>
                                  prev.map((m) =>
                                    m.id === model.id
                                      ? { ...m, enabled: !m.enabled }
                                      : m,
                                  ),
                                )
                              }
                              className="accent-violet-500 rounded"
                            />
                            <div className="min-w-0 flex-1">
                              <div
                                className={`text-xs font-medium truncate ${
                                  isUnavailable
                                    ? "text-zinc-400 line-through"
                                    : "text-zinc-200"
                                }`}
                              >
                                {model.label}
                              </div>
                              {model.label !== model.id && (
                                <div className="text-[0.625rem] font-mono text-zinc-500 truncate">
                                  {model.id}
                                </div>
                              )}
                            </div>
                          </label>
                          <div className="flex flex-wrap items-center gap-1 shrink-0">
                            {isUnavailable && (
                              <MetaTag tone="amber">Unavailable</MetaTag>
                            )}
                            {ctxLabel && <MetaTag mono>{ctxLabel}</MetaTag>}
                            {model.supports_vision && (
                              <MetaTag tone="violet">Vision</MetaTag>
                            )}
                            {model.supports_reasoning && (
                              <MetaTag tone="emerald">Reasoning</MetaTag>
                            )}
                            <button
                              type="button"
                              onClick={() =>
                                setFormModels((prev) =>
                                  prev.filter((m) => m.id !== model.id),
                                )
                              }
                              aria-label={`Remove ${model.id}`}
                              className="text-zinc-500 hover:text-rose-300 p-0.5 ml-0.5"
                            >
                              <X className="h-3.5 w-3.5" aria-hidden="true" />
                            </button>
                          </div>
                        </div>
                      );
                    })}
                    {visibleFormModels.length === 0 && (
                      <p className="text-center text-[0.6875rem] text-zinc-500 py-2">
                        No models match "{modelSearch}".
                      </p>
                    )}
                  </div>
                )}

                <div className="flex items-center gap-2 pt-1">
                  <label htmlFor="provider-custom-model-id" className="sr-only">
                    Custom model ID
                  </label>
                  <input
                    id="provider-custom-model-id"
                    type="text"
                    value={customModelId}
                    onChange={(e) => setCustomModelId(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        handleAddCustomModel();
                      }
                    }}
                    placeholder="Add custom model ID…"
                    className="flex-1 rounded-lg bg-zinc-950 border border-zinc-700 px-3 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                  <button
                    type="button"
                    onClick={handleAddCustomModel}
                    className="px-2.5 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
                  >
                    Add
                  </button>
                </div>
              </div>
            </div>

            {/* Modal Footer */}
            <div className="px-5 py-3.5 border-t border-zinc-800/80 bg-zinc-950/40 flex items-center justify-end gap-2 shrink-0">
              <button
                type="button"
                onClick={() => setModalOpen(false)}
                className="px-3 py-2 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={isSaving || !formName.trim() || !formBaseUrl.trim()}
                className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
              >
                {isSaving && <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />}
                {editingId ? "Save Changes" : "Save Provider"}
              </button>
            </div>
          </form>
        </div>
      )}
    </section>
  );
}
