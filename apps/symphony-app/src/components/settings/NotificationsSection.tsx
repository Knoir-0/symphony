import { useCallback, useEffect, useState } from "react";
import { Bell, ExternalLink, Loader2, Send } from "lucide-react";
import {
  DEFAULT_NOTIFICATION_CONFIG,
  getNotificationPermissionState,
  getNotificationSettings,
  openOsNotificationSettings,
  requestNotificationPermission,
  sendTestNotification,
  updateNotificationSettings,
} from "../../api";
import type {
  NotificationConfig,
  NotificationOutcomeScope,
  NotificationPermissionState,
} from "../../types";
import { MetaTag, StatusDot, StatusPill } from "../ui/Badge";
import { SegmentedControl } from "../ui/SegmentedControl";
import { Switch } from "../ui/Switch";
import { useToast } from "../ui/Toast";

interface NotificationsSectionProps {
  onConfigChange?: (config: NotificationConfig) => void;
}

const BINARY_OUTCOME_OPTIONS: Array<{
  value: NotificationOutcomeScope;
  label: string;
}> = [
  { value: "all", label: "Completed & failed" },
  { value: "failures_only", label: "Failures only" },
];

export function NotificationsSection({
  onConfigChange,
}: NotificationsSectionProps) {
  const toast = useToast();
  const [config, setConfig] = useState<NotificationConfig>(
    DEFAULT_NOTIFICATION_CONFIG,
  );
  const [permission, setPermission] =
    useState<NotificationPermissionState>("not_determined");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [sendingTest, setSendingTest] = useState(false);

  const loadState = useCallback(async () => {
    try {
      const [cfg, perm] = await Promise.all([
        getNotificationSettings(),
        getNotificationPermissionState(),
      ]);
      setConfig(cfg);
      setPermission(perm);
      onConfigChange?.(cfg);
    } catch (err) {
      toast.error(`Failed loading notification settings: ${String(err)}`);
    } finally {
      setLoading(false);
    }
  }, [onConfigChange, toast]);

  useEffect(() => {
    void loadState();
  }, [loadState]);

  // Refresh OS permission status when returning to the window (e.g. after visiting OS Settings).
  useEffect(() => {
    const onFocus = () => {
      void getNotificationPermissionState()
        .then(setPermission)
        .catch(() => {});
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  const persistConfig = useCallback(
    async (next: NotificationConfig) => {
      const prev = config;
      setConfig(next);
      onConfigChange?.(next);
      setSaving(true);
      try {
        const saved = await updateNotificationSettings(next);
        setConfig(saved);
        onConfigChange?.(saved);
      } catch (err) {
        setConfig(prev);
        onConfigChange?.(prev);
        toast.error(`Failed saving notification settings: ${String(err)}`);
      } finally {
        setSaving(false);
      }
    },
    [config, onConfigChange, toast],
  );

  const handleToggleMaster = useCallback(
    async (nextEnabled: boolean) => {
      await persistConfig({ ...config, enabled: nextEnabled });
      if (nextEnabled && permission === "not_determined") {
        try {
          const updatedPerm = await requestNotificationPermission();
          setPermission(updatedPerm);
        } catch (err) {
          toast.error(`Unable to request OS permission: ${String(err)}`);
        }
      }
    },
    [config, permission, persistConfig, toast],
  );

  const handleRequestPermission = useCallback(async () => {
    try {
      const updated = await requestNotificationPermission();
      setPermission(updated);
      if (updated === "granted") {
        toast.success("OS notification permission granted.");
      } else if (updated === "denied") {
        toast.warning(
          "Notifications are blocked by the OS. Allow Symphony in OS Notification Settings.",
        );
      }
    } catch (err) {
      toast.error(`Unable to request OS permission: ${String(err)}`);
    }
  }, [toast]);

  const handleOpenOsSettings = useCallback(async () => {
    try {
      await openOsNotificationSettings();
    } catch (err) {
      toast.error(String(err));
    }
  }, [toast]);

  const handleSendTest = useCallback(async () => {
    setSendingTest(true);
    try {
      await sendTestNotification();
      toast.success("Sent test OS notification.");
    } catch (err) {
      toast.error(String(err));
    } finally {
      setSendingTest(false);
    }
  }, [toast]);

  const activeCategoryCount = [
    config.needs_input,
    config.chat_turns,
    config.automations,
    config.model_downloads,
  ].filter(Boolean).length;

  const masterTone: "neutral" | "emerald" | "amber" | "rose" = !config.enabled
    ? "neutral"
    : permission === "denied"
      ? "rose"
      : permission === "not_determined" || permission === "unsupported"
        ? "amber"
        : activeCategoryCount === 0
          ? "amber"
          : "emerald";

  const masterLabel = !config.enabled
    ? "Off"
    : permission === "denied"
      ? "OS Blocked"
      : permission === "not_determined"
        ? "Permission Needed"
        : permission === "unsupported"
          ? "Unavailable"
          : activeCategoryCount === 0
            ? "All Muted"
            : "Active";

  const permDotTone: "emerald" | "amber" | "rose" =
    permission === "granted"
      ? "emerald"
      : permission === "denied"
        ? "rose"
        : "amber";

  const permHeadline =
    permission === "granted"
      ? "OS notifications allowed"
      : permission === "denied"
        ? "Blocked by operating system"
        : permission === "not_determined"
          ? "System permission not requested"
          : "Native alerts require a packaged app";

  const permDetail =
    permission === "granted"
      ? "Native banners, inline actions, and lock-screen privacy hooks are ready."
      : permission === "denied"
        ? "Allow Symphony in your OS Notification Settings to receive alerts."
        : permission === "not_determined"
          ? "Enabling OS notifications will prompt your OS for permission."
          : "macOS notifications require a bundled .app (unavailable in bare dev binaries).";

  if (loading) {
    return (
      <section className="mx-auto w-full max-w-3xl">
        <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-6 flex items-center gap-3 text-xs text-zinc-400">
          <Loader2
            className="h-4 w-4 animate-spin text-violet-400"
            aria-hidden="true"
          />
          <span>Loading notification preferences…</span>
        </div>
      </section>
    );
  }

  return (
    <section className="mx-auto w-full max-w-3xl space-y-4">
      {/* Hero / Master Switch & OS Permission Card */}
      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
        <div className="p-5 flex items-start justify-between gap-4">
          <div className="flex items-start gap-3 min-w-0">
            <div className="h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-500/30 flex items-center justify-center text-violet-300 shrink-0">
              <Bell className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-semibold text-zinc-100">
                  OS Notifications
                </h3>
                <MetaTag>This device only</MetaTag>
                <StatusPill tone={masterTone}>{masterLabel}</StatusPill>
              </div>
              <p className="text-xs text-zinc-400 leading-relaxed">
                Deliver native alerts when Symphony is unfocused or in the
                background. Interacting with a notification withdraws it across
                paired devices.
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2 shrink-0 pt-0.5">
            {saving && (
              <Loader2
                className="h-3.5 w-3.5 animate-spin text-violet-400"
                aria-hidden="true"
              />
            )}
            <Switch
              checked={config.enabled}
              onChange={(next) => void handleToggleMaster(next)}
              label="Enable OS notifications"
            />
          </div>
        </div>

        {/* OS Permission Row */}
        <div className="px-5 py-3.5 bg-zinc-950/45 flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5 min-w-0">
            <StatusDot tone={permDotTone} />
            <div className="min-w-0">
              <div className="text-xs font-medium text-zinc-200">
                {permHeadline}
              </div>
              <div className="text-[0.6875rem] text-zinc-400">{permDetail}</div>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {permission === "not_determined" && (
              <button
                type="button"
                onClick={() => void handleRequestPermission()}
                className="border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
              >
                Request permission
              </button>
            )}
            {permission === "denied" && (
              <button
                type="button"
                onClick={() => void handleOpenOsSettings()}
                className="inline-flex items-center gap-1.5 border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
              >
                <span>Open OS Settings</span>
                <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
            <button
              type="button"
              onClick={() => void handleSendTest()}
              disabled={
                !config.enabled || permission !== "granted" || sendingTest
              }
              className="inline-flex items-center gap-1.5 border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-45 text-zinc-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
            >
              {sendingTest ? (
                <Loader2
                  className="h-3.5 w-3.5 animate-spin"
                  aria-hidden="true"
                />
              ) : (
                <Send className="h-3.5 w-3.5" aria-hidden="true" />
              )}
              <span>Send test</span>
            </button>
          </div>
        </div>
      </div>

      {/* Event Categories Grouped Quiet Card */}
      <div
        className={`rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden transition-opacity ${
          config.enabled ? "opacity-100" : "opacity-55"
        }`}
      >
        <div className="px-5 py-3 flex flex-wrap items-center justify-between gap-2">
          <span className="text-[0.6875rem] font-medium uppercase tracking-wider text-zinc-500">
            Event Categories
          </span>
          <span className="text-[0.6875rem] text-zinc-500">
            Suppressed while Symphony is focused
          </span>
        </div>

        {/* 1. Needs your input */}
        <div className="p-5 flex items-start justify-between gap-4">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs font-semibold text-zinc-100">
                Needs your input
              </span>
              <MetaTag>Approve once · Deny</MetaTag>
            </div>
            <p className="text-xs text-zinc-400">
              Permission approval requests and agent clarifying questions that
              pause a run.
            </p>
          </div>
          <Switch
            checked={config.needs_input}
            disabled={!config.enabled}
            onChange={(next) =>
              void persistConfig({ ...config, needs_input: next })
            }
            label="Notify when agent needs input"
          />
        </div>

        {/* 2. Chat turns */}
        <div className="p-5 space-y-3">
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-semibold text-zinc-100">
                  Chat turns
                </span>
                <MetaTag>Mark read</MetaTag>
              </div>
              <p className="text-xs text-zinc-400">
                Orchestrate turns completing or failing (deduplicated from
                initial scheduled automation runs).
              </p>
            </div>
            <Switch
              checked={config.chat_turns}
              disabled={!config.enabled}
              onChange={(next) =>
                void persistConfig({ ...config, chat_turns: next })
              }
              label="Notify on chat turns"
            />
          </div>

          <div
            className={`flex flex-wrap items-center justify-between gap-2 pt-0.5 transition-opacity ${
              config.enabled && config.chat_turns
                ? "opacity-100"
                : "opacity-45 pointer-events-none"
            }`}
          >
            <span className="text-[0.6875rem] text-zinc-400">
              Alert condition
            </span>
            <SegmentedControl
              size="sm"
              ariaLabel="Chat turn notification scope"
              options={BINARY_OUTCOME_OPTIONS}
              value={config.chat_turns_scope}
              onChange={(next) =>
                void persistConfig({ ...config, chat_turns_scope: next })
              }
            />
          </div>
        </div>

        {/* 3. Scheduled automations */}
        <div className="p-5 space-y-3">
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-semibold text-zinc-100">
                  Scheduled automations
                </span>
                <MetaTag>Mark read</MetaTag>
              </div>
              <p className="text-xs text-zinc-400">
                Background scheduled runs finishing or failing. Clicking opens
                the run&apos;s Orchestrate thread.
              </p>
            </div>
            <Switch
              checked={config.automations}
              disabled={!config.enabled}
              onChange={(next) =>
                void persistConfig({ ...config, automations: next })
              }
              label="Notify on scheduled automations"
            />
          </div>

          <div
            className={`flex flex-wrap items-center justify-between gap-2 pt-0.5 transition-opacity ${
              config.enabled && config.automations
                ? "opacity-100"
                : "opacity-45 pointer-events-none"
            }`}
          >
            <span className="text-[0.6875rem] text-zinc-400">
              Alert condition
            </span>
            <SegmentedControl
              size="sm"
              ariaLabel="Scheduled automation notification scope"
              options={BINARY_OUTCOME_OPTIONS}
              value={config.automations_scope}
              onChange={(next) =>
                void persistConfig({ ...config, automations_scope: next })
              }
            />
          </div>
        </div>

        {/* 4. Model downloads */}
        <div className="p-5 flex items-start justify-between gap-4">
          <div className="min-w-0 space-y-1">
            <span className="text-xs font-semibold text-zinc-100">
              Model downloads
            </span>
            <p className="text-xs text-zinc-400">
              Catalog, custom URL, or LAN peer model downloads completing or
              failing on this device.
            </p>
          </div>
          <Switch
            checked={config.model_downloads}
            disabled={!config.enabled}
            onChange={(next) =>
              void persistConfig({ ...config, model_downloads: next })
            }
            label="Notify on model downloads"
          />
        </div>
      </div>
    </section>
  );
}
