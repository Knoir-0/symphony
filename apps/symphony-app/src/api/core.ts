export const CHAT_DELTA_EVENT = "symphony://chat-delta";
export const CHAT_TITLE_UPDATED_EVENT = "symphony://chat-title-updated";
export const CHAT_TOOL_EVENT = "symphony://chat-tool";
export const CHAT_STATE_EVENT = "symphony://chat-state";
export const AUTOMATION_UPDATED_EVENT = "symphony://automation-updated";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(
    Math.floor(Math.log(bytes) / Math.log(1024)),
    units.length - 1,
  );
  const val = bytes / 1024 ** idx;
  return `${val >= 10 ? val.toFixed(1) : val.toFixed(2)} ${units[idx]}`;
}

export async function daemonFetch<T>(
  daemonPort: number,
  path: string,
  init?: RequestInit,
): Promise<T> {
  const resp = await fetch(`http://127.0.0.1:${daemonPort}${path}`, {
    ...init,
    headers: {
      "Content-Type": "application/json",
      ...(init?.headers ?? {}),
    },
  });
  if (!resp.ok) {
    let msg = `HTTP ${resp.status}`;
    try {
      const body = (await resp.json()) as { error?: string };
      if (body.error) msg = body.error;
    } catch {
      // ignore parse errors
    }
    throw new Error(msg);
  }
  return (await resp.json()) as T;
}

