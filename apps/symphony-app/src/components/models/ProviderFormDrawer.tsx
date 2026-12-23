import { useEffect, useState, type FormEvent } from "react";
import { AlertCircle, Eye, EyeOff, Loader2, RefreshCw, X } from "lucide-react";
import type {
  ExternalProviderConfig,
  ExternalProviderModel,
  ExternalProviderProtocol,
  ExternalProviderTestResult,
  UpsertExternalProviderRequest,
} from "../../types";
import { MetaTag } from "../ui/Badge";
import { Switch } from "../ui/Switch";
import { formatCtx, PROVIDER_PRESETS } from "./providerPresets";

export interface ProviderFormDrawerProps {
  open: boolean;
  editingProvider: ExternalProviderConfig | null;
  initialPresetId: string;
  onClose: () => void;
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
}

export function ProviderFormDrawer({
  open,
  editingProvider,
  initialPresetId,
  onClose,
  onUpsertProvider,
  onTestDraft,
  onSaved,
}: ProviderFormDrawerProps) {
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
    if (!open) return;
    if (editingProvider) {
      setFormPreset(editingProvider.preset);
      setFormProtocol(editingProvider.protocol);
      setFormName(editingProvider.name);
      setFormBaseUrl(editingProvider.base_url);
      setFormApiKey("");
      setFormHasExistingKey(editingProvider.has_api_key);
      setFormClearKey(false);
      setFormShowKey(false);
      setFormEnabled(editingProvider.enabled);
      setFormModels(editingProvider.models.map((m) => ({ ...m })));
    } else {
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
    setModelSearch("");
    setCustomModelId("");
    setDraftTestResult(null);
  }, [open, editingProvider, initialPresetId]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  const editingId = editingProvider?.id ?? null;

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
        onClose();
      }
    } finally {
      setIsSaving(false);
    }
  };

  const unavailableCount = formModels.filter((m) => m.available === false).length;
  const q = modelSearch.trim().toLowerCase();
  const visibleModels = q
    ? formModels.filter(
        (m) =>
          m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q),
      )
    : formModels;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="provider-drawer-title"
      className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <form
        onSubmit={handleSubmit}
        className="w-full md:max-w-lg bg-zinc-900 border-t md:border-t-0 md:border-l border-zinc-800 rounded-t-3xl md:rounded-none max-h-[88dvh] md:max-h-none md:h-full flex flex-col shadow-2xl overflow-hidden safe-bottom"
      >
        {/* Mobile grab handle */}
        <div className="md:hidden pt-2.5 pb-1 flex justify-center shrink-0">
          <div className="w-10 h-1 rounded-full bg-zinc-700" />
        </div>

        {/* Drawer Header */}
        <div className="px-5 py-3.5 md:py-4 border-b border-zinc-800/80 flex items-center justify-between gap-3 shrink-0">
          <div>
            <h3
              id="provider-drawer-title"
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
            onClick={onClose}
            aria-label="Close drawer"
            className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 flex items-center justify-center transition"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        {/* Drawer Body */}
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
                    onClick={() => applyPreset(preset.id)}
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

          <div className="flex items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-950/60 px-3.5 py-2.5">
            <div>
              <div className="text-xs font-medium text-zinc-200">
                Enable provider in Orchestrate
              </div>
              <div className="text-[0.6875rem] text-zinc-500">
                Disabled providers stay saved but hidden from chat.
              </div>
            </div>
            <Switch
              checked={formEnabled}
              label="Enable provider in Orchestrate"
              onChange={setFormEnabled}
            />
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
                className={`h-3.5 w-3.5 ${isTestingDraft ? "animate-spin" : ""}`}
                aria-hidden="true"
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
                  formModels.filter((m) => m.enabled && m.available !== false)
                    .length
                }{" "}
                selected
              </span>
            </div>

            {unavailableCount > 0 && (
              <div className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-2.5 py-1.5 flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-amber-200">
                <span className="inline-flex items-center gap-1.5">
                  <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  <span>
                    {unavailableCount} model(s) no longer listed by this provider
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
              <div className="space-y-1.5">
                {visibleModels.map((model) => {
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
                {visibleModels.length === 0 && (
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

        {/* Drawer Footer */}
        <div className="px-5 py-3.5 border-t border-zinc-800/80 bg-zinc-950/40 flex items-center justify-end gap-2 shrink-0">
          <button
            type="button"
            onClick={onClose}
            className="px-3 py-2 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={isSaving || !formName.trim() || !formBaseUrl.trim()}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {isSaving && (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            )}
            {editingId ? "Save Changes" : "Save Provider"}
          </button>
        </div>
      </form>
    </div>
  );
}
