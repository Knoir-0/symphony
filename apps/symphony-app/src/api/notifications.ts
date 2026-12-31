import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  NotificationConfig,
  NotificationNavigationTarget,
  NotificationPermissionState,
} from "../types";
import { isTauriRuntime, NOTIFICATION_NAVIGATE_EVENT } from "./core";

export const DEFAULT_NOTIFICATION_CONFIG: NotificationConfig = {
  enabled: false,
  needs_input: true,
  chat_turns: true,
  chat_turns_scope: "all",
  automations: true,
  automations_scope: "all",
  model_downloads: true,
};

let mockConfig: NotificationConfig = { ...DEFAULT_NOTIFICATION_CONFIG };

export async function getNotificationSettings(): Promise<NotificationConfig> {
  if (!isTauriRuntime()) {
    return { ...mockConfig };
  }
  return invoke<NotificationConfig>("get_notification_settings");
}

export async function updateNotificationSettings(
  config: NotificationConfig,
): Promise<NotificationConfig> {
  if (!isTauriRuntime()) {
    mockConfig = { ...config };
    return { ...mockConfig };
  }
  return invoke<NotificationConfig>("update_notification_settings", { config });
}

export async function getNotificationPermissionState(): Promise<NotificationPermissionState> {
  if (!isTauriRuntime()) {
    return "unsupported";
  }
  return invoke<NotificationPermissionState>(
    "get_notification_permission_state",
  );
}

export async function requestNotificationPermission(): Promise<NotificationPermissionState> {
  if (!isTauriRuntime()) {
    return "unsupported";
  }
  return invoke<NotificationPermissionState>("request_notification_permission");
}

export async function openOsNotificationSettings(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await invoke("open_os_notification_settings");
}

export async function sendTestNotification(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await invoke("send_test_notification");
}

export async function consumePendingNotificationNavigation(): Promise<NotificationNavigationTarget | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  return invoke<NotificationNavigationTarget | null>(
    "consume_pending_notification_navigation",
  );
}

export async function subscribeNotificationNavigate(
  handler: (target: NotificationNavigationTarget) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<NotificationNavigationTarget>(
    NOTIFICATION_NAVIGATE_EVENT,
    (evt) => {
      if (evt.payload) {
        handler(evt.payload);
      }
    },
  );
}
