import { useEffect, useRef, useState } from "react";

declare global {
  interface Window {
    SymphonyAndroidBack?: {
      setCanGoBack: (enabled: boolean) => void;
    };
    __symphonyHandleBack?: () => boolean;
  }
}

/**
 * Priority bands for Android back-button resolution (higher runs first;
 * within the same priority, the most recently registered handler wins).
 */
export const BACK_PRIORITY = {
  /** Mobile list -> detail drill-downs (chat thread, studio detail panes). */
  DETAIL: 10,
  /** Inline editors, sub-panes (MemoryWorkspace, create/edit forms, CanvasFocusPane). */
  SUBVIEW: 20,
  /** Bottom sheets, composer popovers, slide-over drawers. */
  OVERLAY: 30,
  /** Top-most ephemeral menus (context menus). */
  MENU: 40,
} as const;

interface BackHandlerEntry {
  id: number;
  priority: number;
  handler: () => boolean | void;
}

const entries: BackHandlerEntry[] = [];
let nextEntryId = 1;
let lastSyncedCanGoBack: boolean | null = null;

function syncNativeBackEnabled() {
  if (typeof window === "undefined") return;
  const canGoBack = entries.length > 0;
  if (canGoBack === lastSyncedCanGoBack) return;
  lastSyncedCanGoBack = canGoBack;
  try {
    window.SymphonyAndroidBack?.setCanGoBack(canGoBack);
  } catch {
    // Ignore bridge errors in non-Android environments.
  }
}

function handleBackPress(): boolean {
  // Sort a snapshot by descending priority, then descending registration id (LIFO).
  const ordered = [...entries].sort(
    (a, b) => b.priority - a.priority || b.id - a.id,
  );
  for (const entry of ordered) {
    const result = entry.handler();
    if (result !== false) {
      return true;
    }
  }
  return false;
}

function ensureGlobalBackHook() {
  if (typeof window === "undefined") return;
  if (window.__symphonyHandleBack !== handleBackPress) {
    window.__symphonyHandleBack = handleBackPress;
  }
}

/**
 * Registers a handler on the Android hardware/gesture back stack while `active` is true.
 * Returning `false` from `onBack` passes the event down to the next handler;
 * returning `true` or `void` consumes it.
 */
export function useBackHandler(
  active: boolean,
  onBack: () => boolean | void,
  priority: number = BACK_PRIORITY.DETAIL,
) {
  const onBackRef = useRef(onBack);
  onBackRef.current = onBack;

  useEffect(() => {
    ensureGlobalBackHook();
    if (!active) {
      syncNativeBackEnabled();
      return;
    }

    const entry: BackHandlerEntry = {
      id: nextEntryId++,
      priority,
      handler: () => onBackRef.current(),
    };
    entries.push(entry);
    syncNativeBackEnabled();

    return () => {
      const idx = entries.indexOf(entry);
      if (idx >= 0) {
        entries.splice(idx, 1);
      }
      syncNativeBackEnabled();
    };
  }, [active, priority]);
}

/**
 * Tracks whether the viewport is currently below a responsive breakpoint
 * (defaults to Tailwind's `lg` breakpoint, 1024px, where studio views switch
 * from side-by-side split layout to mobile list -> detail drill-down).
 */
export function useIsCompactViewport(maxWidthPx = 1023): boolean {
  const [compact, setCompact] = useState<boolean>(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return false;
    }
    return window.matchMedia(`(max-width: ${maxWidthPx}px)`).matches;
  });

  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia(`(max-width: ${maxWidthPx}px)`);
    const update = () => setCompact(mq.matches);
    update();
    mq.addEventListener("change", update);
    return () => mq.removeEventListener("change", update);
  }, [maxWidthPx]);

  return compact;
}
