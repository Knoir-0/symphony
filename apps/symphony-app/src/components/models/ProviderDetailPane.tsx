import { useEffect, useState, type FormEvent } from "react";
import {
  AlertCircle,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Pencil,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import type {
  ExternalProviderConfig,
  ExternalProviderModel,
  ExternalProviderProtocol,
  ExternalProviderTestResult,
  UpsertExternalProviderRequest,
} from "../../types";
import { MetaTag } from "../ui/Badge";
import { InlineConfirm } from "../ui/InlineConfirm";
import { Switch } from "../ui/Switch";
import {
  formatCtx,
  protocolLabel,
  PROVIDER_PRESETS,
} from "./providerPresets";

export type ProviderEditorMode = "view" | "edit" | "create";

export interface ProviderDetailPaneProps {
  mode: ProviderEditorMode;
  provider: ExternalProviderConfig | null;
  initialPresetId?: string;
  isBusy: boolean;
  formId?: string;
  onEdit: (provider: ExternalProviderConfig) => void;
  onCancel?: () => void;
  onTest: (providerId: string) => Promise<void>;
  onToggle: (providerId: string, enabled: boolean) => Promise<void>;
  onDelete: (providerId: string) => Promise<void>;
  onToggleSingleModel: (
    provider: ExternalProviderConfig,
    modelId: string,
  ) => Promise<void>;
  onRemoveUnavailableModels: (
    provider: ExternalProviderConfig,
  ) => Promise<void>;
  onUpsertProvider: (
    request: UpsertExternalProviderRequest,
  ) => Promise<ExternalProviderConfig | null>;
  onTestDraft: (args: {
    protocol: ExternalProviderProtocol;
    baseUrl: string;
    apiKey?: string | null;
    existingProviderId?: string | null;
  }) => Promise<ExternalProviderTestResult>;
  onSaved: (provider: ExternalProviderConfig) => void;
  onSavingChange?: (saving: boolean) => void;
}

export function ProviderDetailPane({
  mode,
  provider,
  initialPresetId = "anthropic",
  isBusy,
  formId = "provider-editor-form",
  onEdit,
  onCancel,
  onTest,
  onToggle,
  onDelete,
  onToggleSingleModel,
  onRemoveUnavailableModels,
  onUpsertProvider,
  onTestDraft,
  onSaved,
  onSavingChange,
}: ProviderDetailPaneProps) {
  const isEditing = mode === "edit" || mode === "create";
  const editingId = mode === "edit" ? (provider?.id ?? null) : null;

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

  const [modelSearch, setModelSearch] = useState("");
  const [customModelId, setCustomModelId] = useState("");
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [isTestingDraft, setIsTestingDraft] = useState(false);
  const [draftTestResult, setDraftTestResult] =
    useState<ExternalProviderTestResult | null>(null);

  useEffect(() => {
    setConfirmDelete(false);
    setModelSearch("");
    setCustomModelId("");
    setDraftTestResult(null);

    if (mode === "edit" && provider) {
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
    } else if (mode === "create") {
      const preset =
        PROVIDER_PRESETS.find((p) => p.id === initialPresetId) ??
        PROVIDER_PRESETS[0];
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
    }
  }, [mode, provider, initialPresetId]);

  useEffect(() => {
    onSavingChange?.(isSaving);
  }, [isSaving, onSavingChange]);

  const applyPreset = (presetId: string) => {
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

          for (const existing of prev) {
            if (!discoveredById.has(existing.id) && existing.enabled) {
              next.push({ ...existing, available: false });
            }
          }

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

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!isEditing) return;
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
        onSaved(saved);
      }
    } finally {
      setIsSaving(false);
    }
  };

  const activeModels = isEditing ? formModels : (provider?.models ?? []);
  const enabledModelsCount = activeModels.filter(
    (m) => m.enabled && m.available !== false,
  ).length;
  const unavailableCount = activeModels.filter(
    (m) => m.available === false,
  ).length;

  const q = modelSearch.trim().toLowerCase();
  const visibleModels = q
    ? activeModels.filter(
        (m) =>
          m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q),
      )
    : activeModels;

  const activeEnabled = isEditing ? formEnabled : (provider?.enabled ?? true);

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
      <div className="w-full sm:w-auto sm:flex sm:justify-end sm:min-w-0 sm:flex-1 sm:max-w-sm">
        {isEditing ? editContent : detailContent}
      </div>
    </div>
  );

  return (
    <form
      id={formId}
      onSubmit={(e) => void handleSubmit(e)}
      className="max-w-3xl mx-auto space-y-5 pb-4"
    >
      {/* Starter Presets Strip (Create mode only, mirrors Automate templates) */}
      {mode === "create" && (
        <div className="space-y-2">
          <div className="text-xs font-medium text-zinc-400 px-0.5">
            Start from a preset
          </div>
          <div className="flex sm:grid sm:grid-cols-5 gap-2 overflow-x-auto no-scrollbar pb-1 sm:pb-0">
            {PROVIDER_PRESETS.map((preset) => {
              const isSelected = formPreset === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => applyPreset(preset.id)}
                  className={`group w-40 sm:w-auto shrink-0 rounded-xl border p-3 text-left transition space-y-0.5 ${
                    isSelected
                      ? "bg-violet-500/15 border-violet-400/45"
                      : "border-zinc-800 bg-zinc-900/50 hover:border-violet-500/45 hover:bg-zinc-900/80"
                  }`}
                >
                  <div
                    className={`text-xs truncate transition ${
                      isSelected
                        ? "font-semibold text-violet-200"
                        : "font-semibold text-zinc-100 group-hover:text-violet-200"
                    }`}
                  >
                    {preset.name}
                  </div>
                  <div className="text-[0.6875rem] text-zinc-500 truncate">
                    {preset.description}
                  </div>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {/* 1. Unboxed Hero / Identity + Inline Actions (Shared Geometry) */}
      <div className="space-y-3">
        <div className="space-y-1.5">
          {/* Protocol Eyebrow Slot */}
          <div className="h-7 flex items-center gap-2">
            {isEditing ? (
              <>
                <label htmlFor="provider-protocol" className="sr-only">
                  Protocol
                </label>
                <select
                  id="provider-protocol"
                  value={formProtocol}
                  onChange={(e) =>
                    setFormProtocol(
                      e.target.value as ExternalProviderProtocol,
                    )
                  }
                  className="h-7 rounded-lg border border-zinc-700 bg-zinc-900 px-2 text-xs font-mono text-zinc-200 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                >
                  <option value="anthropic">Anthropic</option>
                  <option value="gemini">Google Gemini</option>
                  <option value="open_ai_compatible">OpenAI-Compatible</option>
                </select>
              </>
            ) : (
              provider && (
                <>
                  <span className="text-xs font-mono text-zinc-400 truncate">
                    {protocolLabel(provider.protocol)}
                  </span>
                  <MetaTag tone="violet">
                    <ShieldCheck className="h-3 w-3" aria-hidden="true" />
                    Local-first
                  </MetaTag>
                </>
              )
            )}
          </div>

          {/* Title + Inline Action Row (aligned on the same baseline) */}
          <div className="flex flex-col sm:flex-row sm:items-center sm:justify-between gap-3 sm:gap-4">
            <div className="min-w-0 flex-1 min-h-[36px] flex items-center">
              {isEditing ? (
                <>
                  <label htmlFor="provider-name" className="sr-only">
                    Display Name
                  </label>
                  <input
                    id="provider-name"
                    type="text"
                    required
                    value={formName}
                    onChange={(e) => setFormName(e.target.value)}
                    placeholder="e.g. Anthropic"
                    className="w-full h-9 rounded-lg border border-zinc-700 bg-zinc-900 px-3 text-base font-semibold tracking-tight text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                </>
              ) : (
                <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 leading-snug truncate">
                  {provider?.name}
                </h2>
              )}
            </div>

            {/* Inline Action Row (Detail always; Edit on sm+ since mobile uses sticky bottom bar) */}
            <div
              className={`${
                isEditing ? "hidden sm:flex" : "flex"
              } items-center gap-2 shrink-0`}
            >
            {isEditing ? (
              <>
                {onCancel && (
                  <button
                    key="action-cancel"
                    type="button"
                    onClick={onCancel}
                    className="h-9 px-3.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                  >
                    Cancel
                  </button>
                )}
                <button
                  key="action-save"
                  type="submit"
                  disabled={
                    isSaving || !formName.trim() || !formBaseUrl.trim()
                  }
                  className="inline-flex items-center gap-1.5 h-9 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  {isSaving && (
                    <Loader2
                      className="h-3.5 w-3.5 animate-spin"
                      aria-hidden="true"
                    />
                  )}
                  {mode === "create" ? "Save Provider" : "Save Changes"}
                </button>
              </>
            ) : (
              provider && (
                <>
                  <button
                    key="action-test"
                    type="button"
                    disabled={isBusy}
                    onClick={() => void onTest(provider.id)}
                    className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 sm:h-9 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${isBusy ? "animate-spin" : ""}`}
                      aria-hidden="true"
                    />
                    Test Connection
                  </button>

                  <button
                    key="action-edit"
                    type="button"
                    disabled={isBusy}
                    onClick={() => onEdit(provider)}
                    className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 sm:h-9 px-3.5 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition"
                  >
                    <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                    Edit
                  </button>

                  <button
                    key="action-delete"
                    type="button"
                    disabled={isBusy}
                    onClick={() => setConfirmDelete((v) => !v)}
                    className="inline-flex items-center justify-center h-10 w-10 sm:h-9 sm:w-9 rounded-full border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 disabled:opacity-50 text-zinc-400 hover:text-rose-200 transition shrink-0"
                    title="Remove provider"
                    aria-label="Remove provider"
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </>
              )
            )}
            </div>
          </div>
        </div>

        {/* Provider Error Banner (View mode only) */}
        {!isEditing &&
          provider &&
          provider.status === "error" &&
          provider.enabled &&
          provider.last_error && (
            <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs text-rose-200">
              <span className="inline-flex items-center gap-1.5 min-w-0">
                <AlertCircle
                  className="h-3.5 w-3.5 shrink-0"
                  aria-hidden="true"
                />
                <span className="truncate">{provider.last_error}</span>
              </span>
              <button
                type="button"
                onClick={() => onEdit(provider)}
                className="underline font-medium shrink-0"
              >
                Update Key
              </button>
            </div>
          )}

        {/* Inline Delete Confirmation Bar (View mode only, mirrors Automate) */}
        {!isEditing && provider && confirmDelete && (
          <div className="rounded-xl border border-rose-500/35 overflow-hidden">
            <InlineConfirm
              variant="bar"
              prompt={`Remove "${provider.name}" and its locally stored API key?`}
              confirmLabel="Confirm Delete"
              busy={isBusy}
              onConfirm={() => {
                void onDelete(provider.id).then(() => setConfirmDelete(false));
              }}
              onCancel={() => setConfirmDelete(false)}
            />
          </div>
        )}
      </div>

      {/* 2. Connection & Credentials Card (Identical row-by-row skeleton in View & Edit) */}
      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2">
          <span className="text-xs font-semibold text-zinc-400">
            Connection &amp; Credentials
          </span>
          <span className="text-[0.6875rem] font-mono text-zinc-500">
            Keys stay local (0600)
          </span>
        </div>

        {/* Row: Enabled in Orchestrate */}
        <div className="px-4 py-3 flex items-center justify-between gap-4 min-h-[46px]">
          <span className="text-xs text-zinc-400 shrink-0">
            Enabled in Orchestrate
          </span>
          <div className="flex items-center gap-2.5 shrink-0">
            <span
              className={`text-xs font-medium ${
                activeEnabled ? "text-zinc-200" : "text-zinc-500"
              }`}
            >
              {activeEnabled ? "Enabled" : "Disabled"}
            </span>
            <Switch
              checked={activeEnabled}
              disabled={!isEditing && isBusy}
              label={
                provider
                  ? `Toggle ${provider.name}`
                  : "Enable provider in Orchestrate"
              }
              onChange={(next) => {
                if (isEditing) {
                  setFormEnabled(next);
                } else if (provider) {
                  void onToggle(provider.id, next);
                }
              }}
            />
          </div>
        </div>

        {/* Row: Base URL */}
        {renderSettingRow(
          "Base URL",
          <span
            className="text-xs font-mono text-zinc-100 truncate"
            title={provider?.base_url}
          >
            {provider?.base_url}
          </span>,
          <input
            id="provider-base-url"
            type="url"
            required
            value={formBaseUrl}
            onChange={(e) => setFormBaseUrl(e.target.value)}
            placeholder="https://api.anthropic.com"
            className="w-full h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
          />,
          "provider-base-url",
        )}

        {/* Row: API Key */}
        {renderSettingRow(
          "API Key",
          <span className="inline-flex items-center gap-1.5 text-xs font-mono text-zinc-200">
            <KeyRound
              className="h-3 w-3 text-zinc-400 shrink-0"
              aria-hidden="true"
            />
            <span className="truncate">
              {provider?.key_mask
                ? `${provider.key_mask} (local only)`
                : "No API key"}
            </span>
          </span>,
          <div className="w-full space-y-1.5">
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
                className="w-full h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 pr-8 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
              />
              <button
                type="button"
                onClick={() => setFormShowKey((v) => !v)}
                aria-label={formShowKey ? "Hide API key" : "Show API key"}
                className="absolute right-2.5 top-2.5 text-zinc-400 hover:text-zinc-200"
              >
                {formShowKey ? (
                  <EyeOff className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <Eye className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-zinc-500">
              {formHasExistingKey && !formApiKey ? (
                <label className="inline-flex items-center gap-1.5 text-zinc-400 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={formClearKey}
                    onChange={(e) => setFormClearKey(e.target.checked)}
                    className="accent-rose-500 rounded"
                  />
                  Clear stored key
                </label>
              ) : (
                <span />
              )}
              <span id="provider-api-key-help">
                {formHasExistingKey && !formClearKey
                  ? "Leave blank to keep"
                  : formProtocol === "open_ai_compatible"
                    ? "Optional for local servers"
                    : "Stored locally (0600)"}
              </span>
            </div>
          </div>,
          "provider-api-key",
        )}
      </section>

      {/* 3. Models Exposed in Orchestrate Card (Shared across View, Edit, Create) */}
      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2.5">
          <div>
            <h4 className="text-xs font-semibold text-zinc-100">
              Models Exposed in Orchestrate
            </h4>
            <p className="text-[0.6875rem] text-zinc-500 mt-0.5">
              Enabled tool-calling models appear in the Orchestrate model picker
            </p>
          </div>
          <div className="flex items-center gap-2.5 shrink-0">
            <span className="text-[0.6875rem] font-mono text-violet-300">
              {enabledModelsCount} / {activeModels.length} enabled
            </span>
            {isEditing && (
              <button
                type="button"
                disabled={isTestingDraft || !formBaseUrl.trim()}
                onClick={() => void handleTestDraft()}
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${isTestingDraft ? "animate-spin" : ""}`}
                  aria-hidden="true"
                />
                Test &amp; Fetch
              </button>
            )}
          </div>
        </div>

        {/* Draft Test & Fetch Status Banner (Edit/Create when active) */}
        {isEditing && (isTestingDraft || draftTestResult) && (
          <div
            role="status"
            aria-live="polite"
            className="px-4 py-2.5 bg-zinc-950/40 text-xs text-zinc-400"
          >
            {isTestingDraft ? (
              <span>Verifying endpoint &amp; fetching models…</span>
            ) : draftTestResult?.ok ? (
              <span className="text-emerald-300 font-medium">
                Verified in {draftTestResult.latency_ms} ms ·{" "}
                {draftTestResult.discovered_models.length} tool-calling{" "}
                {draftTestResult.discovered_models.length === 1
                  ? "model"
                  : "models"}
              </span>
            ) : (
              <span className="text-rose-300">
                {draftTestResult?.error || "Connection test failed"}
              </span>
            )}
          </div>
        )}

        {/* Unavailable Models Warning */}
        {unavailableCount > 0 && (
          <div className="px-4 py-2.5 bg-amber-500/10 flex flex-wrap items-center justify-between gap-2 text-xs text-amber-200">
            <span className="inline-flex items-center gap-1.5">
              <AlertCircle
                className="h-3.5 w-3.5 shrink-0"
                aria-hidden="true"
              />
              <span>
                {unavailableCount} model(s) no longer listed by this provider
              </span>
            </span>
            <button
              type="button"
              disabled={!isEditing && isBusy}
              onClick={() => {
                if (isEditing) {
                  setFormModels((prev) =>
                    prev.filter((m) => m.available !== false),
                  );
                } else if (provider) {
                  void onRemoveUnavailableModels(provider);
                }
              }}
              className="underline font-medium hover:text-amber-100 disabled:opacity-50"
            >
              Remove unavailable
            </button>
          </div>
        )}

        {/* Filter Input */}
        {activeModels.length > 6 && (
          <div className="px-4 py-2.5 bg-zinc-950/40">
            <div className="relative">
              <Search
                className="h-3.5 w-3.5 text-zinc-500 absolute left-3 top-2.5"
                aria-hidden="true"
              />
              <label htmlFor="provider-model-search" className="sr-only">
                Filter models
              </label>
              <input
                id="provider-model-search"
                type="text"
                value={modelSearch}
                onChange={(e) => setModelSearch(e.target.value)}
                placeholder="Filter exposed models…"
                className="w-full rounded-lg bg-zinc-950 border border-zinc-800 pl-8 pr-3 py-1.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
              />
            </div>
          </div>
        )}

        {/* Model Rows / Empty State */}
        {activeModels.length === 0 ? (
          <div className="p-6 text-center space-y-2">
            {isEditing ? (
              <p className="text-xs text-zinc-400">
                Click <strong className="text-zinc-200">Test &amp; Fetch</strong>{" "}
                after entering your API key to load available tool-calling
                models, or add a custom model ID below.
              </p>
            ) : (
              <>
                <p className="text-xs text-zinc-400">
                  No models listed yet. Test connection or edit this provider to
                  discover available models.
                </p>
                {provider && (
                  <button
                    type="button"
                    disabled={isBusy}
                    onClick={() => void onTest(provider.id)}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${isBusy ? "animate-spin" : ""}`}
                      aria-hidden="true"
                    />
                    Fetch Models
                  </button>
                )}
              </>
            )}
          </div>
        ) : visibleModels.length === 0 ? (
          <div className="p-5 text-center text-xs text-zinc-500">
            No models match "{modelSearch}".
          </div>
        ) : (
          visibleModels.map((model) => {
            const ctxLabel = formatCtx(model.context_length);
            const isUnavailable = model.available === false;
            return (
              <div
                key={model.id}
                className={`px-4 py-3 flex items-center justify-between gap-3 ${
                  isUnavailable ? "bg-amber-500/[0.04]" : ""
                }`}
              >
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span
                      className={`text-xs font-medium truncate ${
                        isUnavailable
                          ? "text-zinc-400 line-through"
                          : "text-zinc-100"
                      }`}
                    >
                      {model.label}
                    </span>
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
                  </div>
                  {model.label !== model.id && (
                    <div className="text-[0.6875rem] font-mono text-zinc-500 truncate">
                      {model.id}
                    </div>
                  )}
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  <Switch
                    checked={model.enabled}
                    disabled={(!isEditing && isBusy) || isUnavailable}
                    label={`Expose ${model.label} in Orchestrate`}
                    onChange={() => {
                      if (isEditing) {
                        setFormModels((prev) =>
                          prev.map((m) =>
                            m.id === model.id
                              ? { ...m, enabled: !m.enabled }
                              : m,
                          ),
                        );
                      } else if (provider) {
                        void onToggleSingleModel(provider, model.id);
                      }
                    }}
                  />
                  {isEditing && (
                    <button
                      type="button"
                      onClick={() =>
                        setFormModels((prev) =>
                          prev.filter((m) => m.id !== model.id),
                        )
                      }
                      aria-label={`Remove ${model.id}`}
                      className="text-zinc-500 hover:text-rose-300 p-1 transition"
                    >
                      <X className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  )}
                </div>
              </div>
            );
          })
        )}

        {/* Add Custom Model ID Row (Edit/Create mode only) */}
        {isEditing && (
          <div className="px-4 py-3 bg-zinc-950/40 flex items-center gap-2">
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
              className="flex-1 h-8 rounded-lg bg-zinc-950 border border-zinc-700 px-3 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            <button
              type="button"
              onClick={handleAddCustomModel}
              className="h-8 px-3 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
            >
              Add
            </button>
          </div>
        )}
      </section>
    </form>
  );
}
