import { Plus, RefreshCw, ShieldCheck } from "lucide-react";
import type {
  ExternalProviderConfig,
  ExternalProviderPolicy,
} from "../../types";
import { MetaTag, StatusPill } from "../ui/Badge";
import { Switch } from "../ui/Switch";
import { PROVIDER_PRESETS } from "./providerPresets";

export interface ExternalPolicyPaneProps {
  providers: ExternalProviderConfig[];
  policy: ExternalProviderPolicy;
  isTestingAll: boolean;
  onUpdatePolicy: (policy: ExternalProviderPolicy) => Promise<void>;
  onTestAllProviders: () => Promise<void>;
  onAddProvider: (presetId: string) => void;
}

export function ExternalPolicyPane({
  providers,
  policy,
  isTestingAll,
  onUpdatePolicy,
  onTestAllProviders,
  onAddProvider,
}: ExternalPolicyPaneProps) {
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

  return (
    <div className="max-w-3xl mx-auto space-y-4">
      {/* 1. Local-First Routing & Privacy Guardrails Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-1 min-w-0">
            <div className="flex flex-wrap items-center gap-2 text-xs text-zinc-400">
              <span className="font-medium text-zinc-300">
                External Inference
              </span>
              <span>·</span>
              <span className="font-mono">{providers.length} configured</span>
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
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium transition"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${isTestingAll ? "animate-spin" : ""}`}
                  aria-hidden="true"
                />
                {isTestingAll ? "Testing…" : "Test All"}
              </button>
            )}
          </div>
        </div>

        {/* Routing Mode Radio Cards */}
        <div className="space-y-3 pt-3 border-t border-zinc-800/80">
          <div className="text-xs font-semibold text-zinc-200">
            External Routing Mode
          </div>
          <div
            role="radiogroup"
            aria-label="External provider routing mode"
            className="grid grid-cols-1 sm:grid-cols-2 gap-2.5"
          >
            <button
              type="button"
              role="radio"
              aria-checked={policy.routing_mode === "explicit"}
              onClick={() =>
                void onUpdatePolicy({ ...policy, routing_mode: "explicit" })
              }
              className={`text-left rounded-xl border p-3.5 transition ${
                policy.routing_mode === "explicit"
                  ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                  : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700"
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
                Prompts stay on local / LAN models unless you pick an external
                model in Orchestrate.
              </p>
            </button>

            <button
              type="button"
              role="radio"
              aria-checked={policy.routing_mode === "fallback"}
              onClick={() =>
                void onUpdatePolicy({ ...policy, routing_mode: "fallback" })
              }
              className={`text-left rounded-xl border p-3.5 transition ${
                policy.routing_mode === "fallback"
                  ? "border-violet-500/60 bg-violet-500/15 ring-1 ring-violet-500/30"
                  : "border-zinc-800 bg-zinc-950/60 hover:border-zinc-700"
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

          <div className="flex items-center justify-between gap-3 pt-2">
            <div>
              <div className="text-xs font-medium text-zinc-200">
                Show external indicator for workspace chats
              </div>
              <div className="text-[0.6875rem] text-zinc-500">
                Highlight when an external API model is active in the composer.
              </div>
            </div>
            <Switch
              checked={policy.confirm_workspace_files}
              label="Show external indicator for workspace chats"
              onChange={(next) =>
                void onUpdatePolicy({
                  ...policy,
                  confirm_workspace_files: next,
                })
              }
            />
          </div>

          <div className="flex items-center justify-between gap-3 pt-3 border-t border-zinc-800/80">
            <div>
              <div className="text-xs font-medium text-zinc-200">
                Proxy external providers to paired LAN peers
              </div>
              <div className="text-[0.6875rem] text-zinc-500">
                Disabled by default. API keys never leave this device.
              </div>
            </div>
            <Switch
              checked={policy.share_with_lan}
              label="Proxy external providers to paired LAN peers"
              onChange={(next) =>
                void onUpdatePolicy({
                  ...policy,
                  share_with_lan: next,
                })
              }
            />
          </div>
        </div>
      </div>

      {/* 2. Quick-Add Presets Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-3">
        <div>
          <h4 className="text-xs font-semibold text-zinc-100">
            Quick-Add External Provider
          </h4>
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
              onClick={() => onAddProvider(preset.id)}
              className="text-left rounded-xl border border-zinc-800 bg-zinc-950/60 hover:border-zinc-700 hover:bg-zinc-900/80 p-3 transition flex flex-col justify-between gap-1.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-zinc-100">
                  {preset.name}
                </span>
                <Plus
                  className="h-3.5 w-3.5 text-violet-300 shrink-0"
                  aria-hidden="true"
                />
              </div>
              <span className="text-[0.6875rem] text-zinc-400 leading-snug">
                {preset.description}
              </span>
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
