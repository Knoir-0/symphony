import { useState } from "react";
import {
  AlertCircle,
  KeyRound,
  Pencil,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import type { ExternalProviderConfig } from "../../types";
import { MetaTag, StatusPill } from "../ui/Badge";
import { InlineConfirm } from "../ui/InlineConfirm";
import { Switch } from "../ui/Switch";
import { formatCtx, protocolLabel } from "./providerPresets";

export interface ProviderDetailPaneProps {
  provider: ExternalProviderConfig;
  isBusy: boolean;
  onEdit: (provider: ExternalProviderConfig) => void;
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
}

export function ProviderDetailPane({
  provider,
  isBusy,
  onEdit,
  onTest,
  onToggle,
  onDelete,
  onToggleSingleModel,
  onRemoveUnavailableModels,
}: ProviderDetailPaneProps) {
  const [modelSearch, setModelSearch] = useState("");
  const [confirmDelete, setConfirmDelete] = useState(false);

  const enabledModelsCount = provider.models.filter(
    (m) => m.enabled && m.available !== false,
  ).length;
  const unavailableCount = provider.models.filter(
    (m) => m.available === false,
  ).length;

  const q = modelSearch.trim().toLowerCase();
  const visibleModels = q
    ? provider.models.filter(
        (m) =>
          m.id.toLowerCase().includes(q) || m.label.toLowerCase().includes(q),
      )
    : provider.models;

  return (
    <div className="max-w-3xl mx-auto space-y-4">
      {/* 1. Provider Summary Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-3.5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-start gap-3 min-w-0 flex-1">
            <div
              className={`h-10 w-10 rounded-xl border border-zinc-800 bg-zinc-950 flex items-center justify-center shrink-0 text-xs font-semibold ${
                provider.status === "error" && provider.enabled
                  ? "text-rose-300"
                  : provider.enabled
                    ? "text-violet-300"
                    : "text-zinc-500"
              }`}
            >
              {provider.name.slice(0, 2).toUpperCase()}
            </div>

            <div className="min-w-0 flex-1 space-y-1">
              <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
                <MetaTag mono>{protocolLabel(provider.protocol)}</MetaTag>
                <MetaTag tone="violet">
                  <ShieldCheck className="h-3 w-3" aria-hidden="true" />
                  Local-first
                </MetaTag>
              </div>
              <h3 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 truncate">
                {provider.name}
              </h3>
              <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs font-mono text-zinc-400">
                <span className="truncate max-w-full">{provider.base_url}</span>
                <span>·</span>
                <span className="inline-flex items-center gap-1">
                  <KeyRound className="h-3 w-3" aria-hidden="true" />
                  {provider.key_mask
                    ? `${provider.key_mask} (local only)`
                    : "No API key"}
                </span>
              </div>
            </div>
          </div>

          <div className="flex items-center gap-2.5 shrink-0">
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
              <StatusPill tone="emerald" dotColor="bg-emerald-400" pulse mono>
                Online
                {provider.latency_ms != null ? ` · ${provider.latency_ms} ms` : ""}
              </StatusPill>
            ) : (
              <StatusPill tone="neutral" dotColor="bg-zinc-400" mono>
                Untested
              </StatusPill>
            )}
            <Switch
              checked={provider.enabled}
              disabled={isBusy}
              label={`Toggle ${provider.name}`}
              onChange={(next) => void onToggle(provider.id, next)}
            />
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
                onClick={() => onEdit(provider)}
                className="underline font-medium shrink-0"
              >
                Update Key
              </button>
            </div>
          )}

        <div className="pt-3 border-t border-zinc-800/80 flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={isBusy}
              onClick={() => void onTest(provider.id)}
              className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${isBusy ? "animate-spin" : ""}`}
                aria-hidden="true"
              />
              Test Connection
            </button>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => onEdit(provider)}
              className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
            >
              <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
              Edit Provider
            </button>
          </div>

          {confirmDelete ? (
            <InlineConfirm
              prompt="Remove key & config?"
              confirmLabel="Confirm Delete"
              busy={isBusy}
              onConfirm={() => {
                void onDelete(provider.id).then(() => setConfirmDelete(false));
              }}
              onCancel={() => setConfirmDelete(false)}
            />
          ) : (
            <button
              type="button"
              disabled={isBusy}
              onClick={() => setConfirmDelete(true)}
              className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 disabled:opacity-50 text-rose-200 text-xs font-medium transition"
            >
              <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              Remove
            </button>
          )}
        </div>
      </div>

      {/* 2. Full-Flow Exposed Models Card (No cramped nested scrollbox) */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2.5">
          <div>
            <h4 className="text-xs font-semibold text-zinc-100">
              Models Exposed in Orchestrate
            </h4>
            <p className="text-[0.6875rem] text-zinc-500 mt-0.5">
              Enabled models appear in the Orchestrate model picker
            </p>
          </div>
          <span className="text-[0.6875rem] font-mono text-violet-300">
            {enabledModelsCount} / {provider.models.length} enabled
          </span>
        </div>

        {unavailableCount > 0 && (
          <div className="px-4 py-2.5 bg-amber-500/10 flex flex-wrap items-center justify-between gap-2 text-xs text-amber-200">
            <span className="inline-flex items-center gap-1.5">
              <AlertCircle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>
                {unavailableCount} model(s) no longer listed by this provider
              </span>
            </span>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => void onRemoveUnavailableModels(provider)}
              className="underline font-medium hover:text-amber-100 disabled:opacity-50"
            >
              Remove unavailable
            </button>
          </div>
        )}

        {provider.models.length > 6 && (
          <div className="px-4 py-2.5 bg-zinc-950/40">
            <div className="relative">
              <Search
                className="h-3.5 w-3.5 text-zinc-500 absolute left-3 top-2.5"
                aria-hidden="true"
              />
              <input
                type="text"
                value={modelSearch}
                onChange={(e) => setModelSearch(e.target.value)}
                placeholder="Filter exposed models…"
                className="w-full rounded-lg bg-zinc-950 border border-zinc-800 pl-8 pr-3 py-1.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
              />
            </div>
          </div>
        )}

        {provider.models.length === 0 ? (
          <div className="p-6 text-center space-y-2">
            <p className="text-xs text-zinc-400">
              No models listed yet. Test connection or edit this provider to
              discover available models.
            </p>
            <button
              type="button"
              disabled={isBusy}
              onClick={() => void onTest(provider.id)}
              className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${isBusy ? "animate-spin" : ""}`}
                aria-hidden="true"
              />
              Fetch Models
            </button>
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

                <Switch
                  checked={model.enabled}
                  disabled={isBusy || isUnavailable}
                  label={`Expose ${model.label} in Orchestrate`}
                  onChange={() =>
                    void onToggleSingleModel(provider, model.id)
                  }
                />
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}
