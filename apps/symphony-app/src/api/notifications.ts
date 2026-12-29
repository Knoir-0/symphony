import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  NotificationFocusContext,
  NotificationNavigatePayload,
  NotificationPreferences,
  NotificationRecord,
  NotificationSummary,
  NotificationsUpdatedPayload,
  OsNotificationPermissionDto,
} from "../types";
import {
  isTauriRuntime,
  NOTIFICATIONS_UPDATED_EVENT,
  NOTIFICATION_NAVIGATE_EVENT,
} from "./core";

const DEFAULT_NOTIFICATION_PREFERENCES: NotificationPreferences = {
  enabled: true,
  approvals_and_questions: true,
  agent_turns: true,
  automation_runs: true,
  automation_failures_only: false,
  model_downloads: true,
  mesh_and_runtime_alerts: true,
};

let mockPreferences: NotificationPreferences = {
  ...DEFAULT_NOTIFICATION_PREFERENCES,
};
let mockNotifications: NotificationRecord[] = [];

function computeMockSummary(): NotificationSummary {
  const unread = mockNotifications.filter((n) => !n.read_at).length;
  const pending_actions = mockNotifications.filter(
    (n) => n.requires_action && !n.resolved_at,
  ).length;
  return {
    total: mockNotifications.length,
    unread,
    pending_actions,
  };
}

export async function listNotifications(
  limit = 100,
): Promise<NotificationRecord[]> {
  if (!isTauriRuntime()) {
    return [...mockNotifications].slice(0, limit);
  }
  return invoke<NotificationRecord[]>("list_notifications", { limit });
}

export async function getNotificationSummary(): Promise<NotificationSummary> {
  if (!isTauriRuntime()) {
    return computeMockSummary();
  }
  return invoke<NotificationSummary>("get_notification_summary");
}

export async function markNotificationRead(
  id: string,
): Promise<NotificationRecord | null> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    mockNotifications = mockNotifications.map((n) =>
      n.id === id ? { ...n, read_at: n.read_at ?? now } : n,
    );
    return mockNotifications.find((n) => n.id === id) ?? null;
  }
  return invoke<NotificationRecord | null>("mark_notification_read", { id });
}

export async function markAllNotificationsRead(
  includePending = false,
): Promise<NotificationSummary> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    mockNotifications = mockNotifications.map((n) =>
      includePending || !n.requires_action || n.resolved_at
        ? { ...n, read_at: n.read_at ?? now }
        : n,
    );
    return computeMockSummary();
  }
  return invoke<NotificationSummary>("mark_all_notifications_read", {
    includePending,
  });
}

export async function clearResolvedNotifications(): Promise<number> {
  if (!isTauriRuntime()) {
    const before = mockNotifications.length;
    mockNotifications = mockNotifications.filter(
      (n) => !n.read_at || (n.requires_action && !n.resolved_at),
    );
    return before - mockNotifications.length;
  }
  return invoke<number>("clear_resolved_notifications");
}

export async function deleteNotification(
  id: string,
): Promise<NotificationSummary> {
  if (!isTauriRuntime()) {
    mockNotifications = mockNotifications.filter((n) => n.id !== id);
    return computeMockSummary();
  }
  return invoke<NotificationSummary>("delete_notification", { id });
}

export async function getNotificationPreferences(): Promise<NotificationPreferences> {
  if (!isTauriRuntime()) {
    return { ...mockPreferences };
  }
  return invoke<NotificationPreferences>("get_notification_preferences");
}

export async function updateNotificationPreferences(
  preferences: NotificationPreferences,
): Promise<NotificationPreferences> {
  if (!isTauriRuntime()) {
    mockPreferences = { ...preferences };
    return { ...mockPreferences };
  }
  return invoke<NotificationPreferences>("update_notification_preferences", {
    preferences,
  });
}

export async function updateNotificationFocusContext(
  context: NotificationFocusContext,
): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke<void>("update_notification_focus_context", { context });
}

export async function takePendingNotificationNavigation(): Promise<NotificationNavigatePayload | null> {
  if (!isTauriRuntime()) return null;
  return invoke<NotificationNavigatePayload | null>(
    "take_pending_notification_navigation",
  );
}

export async function getOsNotificationPermission(): Promise<OsNotificationPermissionDto> {
  if (!isTauriRuntime()) {
    return {
      status: "unsupported_unbundled",
      can_request: false,
      can_open_settings: false,
      note: "Running in browser preview mode. Native OS alerts are available in the Symphony desktop and Android apps.",
    };
  }
  return invoke<OsNotificationPermissionDto>("get_os_notification_permission");
}

export async function requestOsNotificationPermission(): Promise<OsNotificationPermissionDto> {
  if (!isTauriRuntime()) {
    return getOsNotificationPermission();
  }
  return invoke<OsNotificationPermissionDto>(
    "request_os_notification_permission",
  );
}

export async function openOsNotificationSettings(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke<void>("open_os_notification_settings");
}

export async function sendTestNotification(): Promise<NotificationRecord> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    const rec: NotificationRecord = {
      id: `mock-${Date.now()}`,
      dedupe_key: `test:${Date.now()}`,
      category: "mesh_alert",
      severity: "info",
      title: "Symphony notifications are working",
      subtitle: "Test Alert",
      body: "Background alerts, inline permission actions, and cross-device dismissal are active on this device.",
      deep_link: { kind: "inbox" },
      os_tag: `test:${Date.now()}`,
      requires_action: false,
      created_at: now,
      updated_at: now,
    };
    mockNotifications = [rec, ...mockNotifications];
    return rec;
  }
  return invoke<NotificationRecord>("send_test_notification");
}

export async function onNotificationsUpdated(
  handler: (payload: NotificationsUpdatedPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<NotificationsUpdatedPayload>(
    NOTIFICATIONS_UPDATED_EVENT,
    (event) => handler(event.payload),
  );
}

export async function onNotificationNavigate(
  handler: (payload: NotificationNavigatePayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<NotificationNavigatePayload>(
    NOTIFICATION_NAVIGATE_EVENT,
    (event) => handler(event.payload),
  );
}
