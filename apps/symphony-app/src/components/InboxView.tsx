import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowUpRight,
  Bell,
  Check,
  CheckCheck,
  ChevronFirst,
  ChevronLast,
  Clock,
  HardDriveDownload,
  Inbox,
  Loader2,
  MessageSquare,
  Search,
  Settings,
  ShieldCheck,
  TerminalSquare,
  Trash2,
  X,
} from "lucide-react";
import {
  clearResolvedNotifications,
  deleteNotification,
  listNotifications,
  markAllNotificationsRead,
  markNotificationRead,
  onNotificationsUpdated,
  resolvePermissionApproval,
} from "../api";
import type {
  NotificationCategory,
  NotificationDeepLink,
  NotificationRecord,
  NotificationSummary,
  PermissionApprovalStatus,
} from "../types";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";
import { WORKSPACE_LAYOUT_RESET_EVENT } from "../theme";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { SegmentedControl } from "./ui/SegmentedControl";
import { useToast } from "./ui/Toast";

type InboxFilterTab = "all" | "unread" | "actions";
type InboxCategoryFilter = "all" | NotificationCategory;

const INBOX_RAIL_WIDTH_KEY = "symphony.inboxRailWidth";
const INBOX_RAIL_OPEN_KEY = "symphony.inboxRailOpen";
const RAIL_DEFAULT_WIDTH = 280;
const RAIL_MIN_WIDTH = 220;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

function clampRailWidth(width: number, containerWidth?: number): number {
  const dynamicMax =
    containerWidth && containerWidth > 0
      ? Math.max(
          RAIL_MIN_WIDTH,
          Math.min(RAIL_MAX_WIDTH, containerWidth - MAIN_COLUMN_MIN_WIDTH),
        )
      : RAIL_MAX_WIDTH;
  return Math.round(Math.max(RAIL_MIN_WIDTH, Math.min(dynamicMax, width)));
}

function readStoredRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(INBOX_RAIL_WIDTH_KEY);
    if (!raw) return RAIL_DEFAULT_WIDTH;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return RAIL_DEFAULT_WIDTH;
    return clampRailWidth(parsed);
  } catch {
    return RAIL_DEFAULT_WIDTH;
  }
}

function readStoredRailOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(INBOX_RAIL_OPEN_KEY);
    return raw == null ? true : raw === "true";
  } catch {
    return true;
  }
}

function formatRelativeTime(iso: string): string {
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 45) return "just now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  if (days < 7) return `${days}d ago`;
  return new Date(ts).toLocaleDateString();
}

function categoryMeta(rec: NotificationRecord): {
  label: string;
  tone: "violet" | "emerald" | "amber" | "rose" | "neutral";
  icon: ReactNode;
} {
  const isPending = rec.requires_action && !rec.resolved_at;
  switch (rec.category) {
    case "approval":
      return {
        label: "Permission Approval",
        tone: isPending
          ? "amber"
          : rec.resolution === "denied"
            ? "rose"
            : "emerald",
        icon: <ShieldCheck className="h-4 w-4" aria-hidden="true" />,
      };
    case "question":
      return {
        label: "Clarifying Question",
        tone: isPending ? "amber" : "emerald",
        icon: <MessageSquare className="h-4 w-4" aria-hidden="true" />,
      };
    case "agent_turn":
      return {
        label: "Agent Turn",
        tone: rec.severity === "error" ? "rose" : "violet",
        icon: <TerminalSquare className="h-4 w-4" aria-hidden="true" />,
      };
    case "automation":
      return {
        label: "Automation",
        tone: rec.severity === "error" ? "rose" : "emerald",
        icon: <Clock className="h-4 w-4" aria-hidden="true" />,
      };
    case "model_download":
      return {
        label: "Model Download",
        tone: rec.severity === "error" ? "rose" : "emerald",
        icon: <HardDriveDownload className="h-4 w-4" aria-hidden="true" />,
      };
    case "mesh_alert":
    default:
      return {
        label: "Mesh & Runtime",
        tone:
          rec.severity === "error"
            ? "rose"
            : rec.severity === "warning"
              ? "amber"
              : "violet",
        icon: <AlertTriangle className="h-4 w-4" aria-hidden="true" />,
      };
  }
}

function iconBoxToneClasses(
  tone: "violet" | "emerald" | "amber" | "rose" | "neutral",
): string {
  switch (tone) {
    case "violet":
      return "bg-violet-500/15 border-violet-400/35 text-violet-300";
    case "emerald":
      return "bg-emerald-500/15 border-emerald-400/35 text-emerald-300";
    case "amber":
      return "bg-amber-500/15 border-amber-400/35 text-amber-300";
    case "rose":
      return "bg-rose-500/15 border-rose-400/35 text-rose-300";
    default:
      return "bg-zinc-900 border-zinc-800 text-zinc-400";
  }
}

function describeDeepLink(link: NotificationDeepLink): string {
  switch (link.kind) {
    case "goal":
      return "Orchestrate Thread";
    case "automation":
      return "Automate Schedule";
    case "models":
      return "Models Catalog";
    case "mesh":
      return "Mesh Paired Devices";
    case "error_log":
      return "Settings · Error Log";
    case "inbox":
    default:
      return "Inbox";
  }
}

function resolutionLabel(rec: NotificationRecord): string {
  if (rec.requires_action && !rec.resolved_at) {
    return "Awaiting Decision";
  }
  switch (rec.resolution) {
    case "approved_once":
      return "Approved Once";
    case "approved_session":
      return "Allowed for Session";
    case "denied":
      return "Denied";
    case "answered":
      return "Answered";
    case "dismissed":
      return "Dismissed";
    default:
      return rec.read_at ? "Read" : "Unread";
  }
}

export interface InboxViewProps {
  hasMobileNavActivity: boolean;
  onOpenMobileNav: () => void;
  onOpenNotificationSettings: () => void;
  onNavigateDeepLink: (link: NotificationDeepLink) => void;
  onSummaryChange?: (summary: NotificationSummary) => void;
}

export function InboxView({
  hasMobileNavActivity,
  onOpenMobileNav,
  onOpenNotificationSettings,
  onNavigateDeepLink,
  onSummaryChange,
}: InboxViewProps) {
  const toast = useToast();
  const isDesktop = useMediaQuery("(min-width: 1024px)");
  const containerRef = useRef<HTMLDivElement | null>(null);
  const dragStartRef = useRef<{ startX: number; startWidth: number } | null>(
    null,
  );

  const [railOpen, setRailOpen] = useState<boolean>(() => readStoredRailOpen());
  const [railWidth, setRailWidth] = useState<number>(() =>
    readStoredRailWidth(),
  );
  const [isDraggingRail, setIsDraggingRail] = useState(false);

  const [items, setItems] = useState<NotificationRecord[]>([]);
  const [loading, setLoading] = useState(true);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const [filterTab, setFilterTab] = useState<InboxFilterTab>("all");
  const [categoryFilter, setCategoryFilter] =
    useState<InboxCategoryFilter>("all");
  const [searchQuery, setSearchQuery] = useState("");
  const [busyActionId, setBusyActionId] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    try {
      const list = await listNotifications(150);
      setItems(list);
      const unread = list.filter((n) => !n.read_at).length;
      const pending_actions = list.filter(
        (n) => n.requires_action && !n.resolved_at,
      ).length;
      onSummaryChange?.({
        total: list.length,
        unread,
        pending_actions,
      });
      setSelectedId((prev) => {
        if (prev && list.some((n) => n.id === prev)) return prev;
        return list[0]?.id ?? null;
      });
    } finally {
      setLoading(false);
    }
  }, [onSummaryChange]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void onNotificationsUpdated(() => {
      if (!cancelled) void refresh();
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  useEffect(() => {
    const onReset = () => {
      setRailOpen(true);
      setRailWidth(RAIL_DEFAULT_WIDTH);
    };
    window.addEventListener(WORKSPACE_LAYOUT_RESET_EVENT, onReset);
    return () =>
      window.removeEventListener(WORKSPACE_LAYOUT_RESET_EVENT, onReset);
  }, []);

  useEffect(() => {
    try {
      window.localStorage.setItem(INBOX_RAIL_OPEN_KEY, String(railOpen));
    } catch {
      // ignore storage failures
    }
  }, [railOpen]);

  const persistRailWidth = useCallback((w: number) => {
    try {
      window.localStorage.setItem(INBOX_RAIL_WIDTH_KEY, String(w));
    } catch {
      // ignore storage failures
    }
  }, []);

  const handleSeparatorPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      dragStartRef.current = { startX: e.clientX, startWidth: railWidth };
      setIsDraggingRail(true);
    },
    [railWidth],
  );

  const handleSeparatorPointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = dragStartRef.current;
      if (!drag) return;
      const containerW = containerRef.current?.clientWidth;
      const next = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(next);
    },
    [],
  );

  const handleSeparatorPointerUp = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = dragStartRef.current;
      if (!drag) return;
      dragStartRef.current = null;
      setIsDraggingRail(false);
      const containerW = containerRef.current?.clientWidth;
      const finalW = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(finalW);
      persistRailWidth(finalW);
    },
    [persistRailWidth],
  );

  const handleSeparatorReset = useCallback(() => {
    const containerW = containerRef.current?.clientWidth;
    const resetW = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
    setRailWidth(resetW);
    persistRailWidth(resetW);
  }, [persistRailWidth]);

  const handleSeparatorKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      const containerW = containerRef.current?.clientWidth;
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        const next = clampRailWidth(railWidth - RAIL_KEYBOARD_STEP, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        const next = clampRailWidth(railWidth + RAIL_KEYBOARD_STEP, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      } else if (e.key === "Home" || e.key === "0") {
        e.preventDefault();
        const next = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      }
    },
    [persistRailWidth, railWidth],
  );

  useAndroidBackHandler(
    !isDesktop && mobileDetailOpen,
    () => {
      setMobileDetailOpen(false);
      return true;
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  const counts = useMemo(() => {
    const unread = items.filter((n) => !n.read_at).length;
    const actions = items.filter(
      (n) => n.requires_action && !n.resolved_at,
    ).length;
    return { total: items.length, unread, actions };
  }, [items]);

  const filteredItems = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return items.filter((item) => {
      if (filterTab === "unread" && item.read_at) return false;
      if (
        filterTab === "actions" &&
        !(item.requires_action && !item.resolved_at)
      ) {
        return false;
      }
      if (categoryFilter !== "all") {
        if (categoryFilter === "approval") {
          if (item.category !== "approval" && item.category !== "question") {
            return false;
          }
        } else if (item.category !== categoryFilter) {
          return false;
        }
      }
      if (q) {
        const hay = `${item.title} ${item.subtitle ?? ""} ${item.body}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }, [categoryFilter, filterTab, items, searchQuery]);

  const selectedItem = useMemo(
    () => items.find((i) => i.id === selectedId) ?? null,
    [items, selectedId],
  );

  const handleSelectItem = useCallback(
    async (item: NotificationRecord) => {
      setSelectedId(item.id);
      if (!isDesktop) {
        setMobileDetailOpen(true);
      }
      if (!item.read_at && !(item.requires_action && !item.resolved_at)) {
        try {
          await markNotificationRead(item.id);
          await refresh();
        } catch {
          // ignore transient read-mark error
        }
      }
    },
    [isDesktop, refresh],
  );

  const handleResolveApproval = useCallback(
    async (item: NotificationRecord, status: PermissionApprovalStatus) => {
      if (!item.approval_id) return;
      setBusyActionId(item.id);
      try {
        await resolvePermissionApproval(item.approval_id, status);
        await markNotificationRead(item.id);
        await refresh();
        const label =
          status === "approved_once"
            ? "Approved once"
            : status === "approved_session"
              ? "Allowed for session"
              : "Denied";
        toast.success(`${label} — synced dismissal across paired devices.`);
      } catch (err) {
        toast.error(
          err instanceof Error ? err.message : "Failed to resolve approval.",
        );
      } finally {
        setBusyActionId(null);
      }
    },
    [refresh, toast],
  );

  const handleMarkRead = useCallback(
    async (item: NotificationRecord) => {
      setBusyActionId(item.id);
      try {
        await markNotificationRead(item.id);
        await refresh();
      } catch (err) {
        toast.error(
          err instanceof Error ? err.message : "Failed to mark read.",
        );
      } finally {
        setBusyActionId(null);
      }
    },
    [refresh, toast],
  );

  const handleDelete = useCallback(
    async (item: NotificationRecord) => {
      setBusyActionId(item.id);
      try {
        await deleteNotification(item.id);
        if (!isDesktop) setMobileDetailOpen(false);
        await refresh();
      } catch (err) {
        toast.error(
          err instanceof Error ? err.message : "Failed to delete notification.",
        );
      } finally {
        setBusyActionId(null);
      }
    },
    [isDesktop, refresh, toast],
  );

  const handleMarkAllRead = useCallback(async () => {
    try {
      await markAllNotificationsRead(false);
      await refresh();
      toast.success("Marked all non-pending notifications as read.");
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to mark notifications read.",
      );
    }
  }, [refresh, toast]);

  const handleClearResolved = useCallback(async () => {
    try {
      const removed = await clearResolvedNotifications();
      await refresh();
      if (removed > 0) {
        toast.success(
          `Cleared ${removed} resolved notification${removed === 1 ? "" : "s"}.`,
        );
      }
    } catch (err) {
      toast.error(
        err instanceof Error ? err.message : "Failed to clear notifications.",
      );
    }
  }, [refresh, toast]);

  const filterTabs = useMemo(
    () => [
      { value: "all" as const, label: "All", badge: counts.total },
      { value: "unread" as const, label: "Unread", badge: counts.unread },
      { value: "actions" as const, label: "Actions", badge: counts.actions },
    ],
    [counts.actions, counts.total, counts.unread],
  );

  const categoryChips: { id: InboxCategoryFilter; label: string }[] = [
    { id: "all", label: "All" },
    { id: "approval", label: "Approvals" },
    { id: "agent_turn", label: "Turns" },
    { id: "automation", label: "Automate" },
    { id: "model_download", label: "Models" },
    { id: "mesh_alert", label: "Mesh" },
  ];

  const renderRailContent = () => (
    <div className="flex flex-col h-full min-h-0">
      <div className="p-3 space-y-2.5 border-b border-zinc-800/80 shrink-0">
        <div className="relative">
          <Search
            className="h-3.5 w-3.5 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
            aria-hidden="true"
          />
          <input
            type="text"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="Filter inbox..."
            aria-label="Filter notifications"
            className="w-full rounded-lg border border-zinc-700 bg-zinc-950 pl-8 pr-3 py-1.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
          />
        </div>

        <SegmentedControl
          options={filterTabs}
          value={filterTab}
          onChange={setFilterTab}
          size="sm"
          fullWidth
          ariaLabel="Inbox filter"
        />

        <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar pb-0.5">
          {categoryChips.map((chip) => {
            const active = categoryFilter === chip.id;
            return (
              <button
                key={chip.id}
                type="button"
                onClick={() => setCategoryFilter(chip.id)}
                className={`px-2.5 py-1 rounded-full border text-[0.6875rem] whitespace-nowrap transition ${
                  active
                    ? "bg-violet-500/20 border-violet-400/35 text-violet-200 font-medium"
                    : "bg-zinc-950 border-zinc-800 text-zinc-400 hover:text-zinc-200 hover:border-zinc-700"
                }`}
              >
                {chip.label}
              </button>
            );
          })}
        </div>
      </div>

      <div className="flex-1 min-h-0 overflow-y-auto p-2 space-y-1">
        {loading ? (
          <div className="flex items-center justify-center py-10 text-xs text-zinc-500 gap-2">
            <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            Loading inbox…
          </div>
        ) : filteredItems.length === 0 ? (
          <div className="px-4 py-10 text-center space-y-2">
            <div className="h-10 w-10 rounded-xl border border-zinc-800 bg-zinc-900/60 mx-auto flex items-center justify-center text-zinc-500">
              <Inbox className="h-5 w-5" aria-hidden="true" />
            </div>
            <div className="text-xs font-semibold text-zinc-200">
              All caught up
            </div>
            <p className="text-xs text-zinc-500">
              {items.length === 0
                ? "Approvals, background turns, automation runs, and model downloads will appear here."
                : "No notifications match this filter."}
            </p>
          </div>
        ) : (
          filteredItems.map((item) => {
            const meta = categoryMeta(item);
            const isSelected = isDesktop && item.id === selectedId;
            const isPending = item.requires_action && !item.resolved_at;
            const isUnread = !item.read_at;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => void handleSelectItem(item)}
                className={`w-full text-left p-3 rounded-xl border transition space-y-1.5 ${
                  isSelected
                    ? "bg-violet-500/15 border-violet-400/35"
                    : "bg-transparent border-transparent hover:bg-zinc-900/70 hover:border-zinc-800/80"
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className={`h-6 w-6 rounded-lg border flex items-center justify-center shrink-0 ${iconBoxToneClasses(meta.tone)}`}
                    >
                      {meta.icon}
                    </span>
                    <span className="text-xs font-semibold text-zinc-100 truncate">
                      {item.title}
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5 shrink-0">
                    {isUnread && (
                      <StatusDot
                        tone={isPending ? "amber" : "violet"}
                        pulse={isPending}
                        size="sm"
                      />
                    )}
                    <span className="text-[0.6875rem] font-mono text-zinc-500">
                      {formatRelativeTime(item.updated_at)}
                    </span>
                  </div>
                </div>
                <p className="text-xs text-zinc-400 line-clamp-2 leading-relaxed">
                  {item.body}
                </p>
                <div className="flex items-center justify-between gap-2 pt-0.5">
                  <span className="text-[0.6875rem] font-mono text-zinc-500 truncate">
                    {item.subtitle ?? meta.label}
                  </span>
                  {isPending ? (
                    <MetaTag tone="amber">Action</MetaTag>
                  ) : item.resolution ? (
                    <MetaTag
                      tone={item.resolution === "denied" ? "rose" : "emerald"}
                    >
                      {resolutionLabel(item)}
                    </MetaTag>
                  ) : null}
                </div>
              </button>
            );
          })
        )}
      </div>

      <div className="p-2.5 border-t border-zinc-800/80 flex items-center justify-between gap-2 shrink-0 safe-bottom">
        <button
          type="button"
          onClick={() => void handleMarkAllRead()}
          disabled={counts.unread === 0}
          className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full text-xs text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 disabled:opacity-40 transition"
        >
          <CheckCheck className="h-3.5 w-3.5" aria-hidden="true" />
          Mark all read
        </button>
        <button
          type="button"
          onClick={() => void handleClearResolved()}
          disabled={items.every(
            (i) => !i.read_at || (i.requires_action && !i.resolved_at),
          )}
          className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full text-xs text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/70 disabled:opacity-40 transition"
        >
          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
          Clear read
        </button>
      </div>
    </div>
  );

  const renderDetailPane = () => {
    if (!selectedItem) {
      return (
        <div className="flex-1 flex flex-col min-w-0 min-h-0">
          {isDesktop && (
            <div className="h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 flex items-center justify-between gap-3 shrink-0">
              <div className="flex items-center gap-2.5 min-w-0">
                <button
                  type="button"
                  onClick={() => setRailOpen((prev) => !prev)}
                  className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-900/60 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-200 flex items-center justify-center transition"
                  aria-label={railOpen ? "Collapse Inbox rail" : "Expand Inbox rail"}
                  title={railOpen ? "Collapse Inbox rail" : "Expand Inbox rail"}
                >
                  {railOpen ? (
                    <ChevronFirst className="h-4 w-4" aria-hidden="true" />
                  ) : (
                    <ChevronLast className="h-4 w-4" aria-hidden="true" />
                  )}
                </button>
                <span className="text-xs font-medium text-zinc-200">Inbox</span>
              </div>
              <StatusPill tone="neutral">{counts.unread} unread</StatusPill>
            </div>
          )}
          <div className="flex-1 flex items-center justify-center p-8 text-center">
            <div className="max-w-xs space-y-2.5">
              <div className="h-11 w-11 rounded-xl border border-zinc-800 bg-zinc-900/60 mx-auto flex items-center justify-center text-zinc-500">
                <Bell className="h-5 w-5" aria-hidden="true" />
              </div>
              <h3 className="text-sm font-semibold text-zinc-100">
                No notification selected
              </h3>
              <p className="text-xs text-zinc-400 leading-relaxed">
                Select an item from the Inbox rail to inspect details, approve
                pending tool calls, or jump directly to the source thread.
              </p>
              <button
                type="button"
                onClick={onOpenNotificationSettings}
                className="inline-flex items-center gap-1.5 min-h-10 px-4 py-2 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-xs font-medium text-zinc-200 transition"
              >
                <Settings className="h-3.5 w-3.5" aria-hidden="true" />
                Notification Preferences
              </button>
            </div>
          </div>
        </div>
      );
    }

    const meta = categoryMeta(selectedItem);
    const isPendingApproval =
      selectedItem.category === "approval" &&
      selectedItem.requires_action &&
      !selectedItem.resolved_at &&
      Boolean(selectedItem.approval_id);
    const isPendingQuestion =
      selectedItem.category === "question" &&
      selectedItem.requires_action &&
      !selectedItem.resolved_at;
    const isBusy = busyActionId === selectedItem.id;

    return (
      <div className="flex-1 flex flex-col min-w-0 min-h-0">
        {/* Top Bar: passive on desktop, mobile back header on < lg */}
        <div className="safe-top h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 flex items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            {isDesktop ? (
              <button
                type="button"
                onClick={() => setRailOpen((prev) => !prev)}
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-900/60 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-200 flex items-center justify-center transition"
                aria-label={railOpen ? "Collapse Inbox rail" : "Expand Inbox rail"}
                title={railOpen ? "Collapse Inbox rail" : "Expand Inbox rail"}
              >
                {railOpen ? (
                  <ChevronFirst className="h-4 w-4" aria-hidden="true" />
                ) : (
                  <ChevronLast className="h-4 w-4" aria-hidden="true" />
                )}
              </button>
            ) : (
              <button
                type="button"
                onClick={() => setMobileDetailOpen(false)}
                className="h-11 w-11 -ml-1.5 rounded-full hover:bg-zinc-800/70 text-zinc-200 flex items-center justify-center transition"
                aria-label="Back to Inbox list"
              >
                <ArrowLeft className="h-5 w-5" aria-hidden="true" />
              </button>
            )}
            <div className="flex items-center gap-1.5 text-xs truncate">
              <span className="text-zinc-500">Inbox</span>
              <span className="text-zinc-600">/</span>
              <span className="font-medium text-zinc-100 truncate">
                {meta.label}
              </span>
            </div>
          </div>

          <StatusPill
            tone={meta.tone}
            pulse={selectedItem.requires_action && !selectedItem.resolved_at}
          >
            {resolutionLabel(selectedItem)}
          </StatusPill>
        </div>

        {/* Quiet Card Stack Detail Body */}
        <div className="flex-1 min-h-0 overflow-y-auto px-4 sm:px-6 py-5 safe-bottom">
          <div className="max-w-3xl mx-auto space-y-4">
            <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-5 space-y-4">
              <div className="flex items-start gap-3 min-w-0">
                <div
                  className={`h-9 w-9 rounded-xl border flex items-center justify-center shrink-0 ${iconBoxToneClasses(meta.tone)}`}
                >
                  {meta.icon}
                </div>
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5 text-xs text-zinc-400">
                    <span>{meta.label}</span>
                    <span>·</span>
                    <span className="font-mono">
                      {formatRelativeTime(selectedItem.updated_at)}
                    </span>
                    {selectedItem.source_node_name && (
                      <>
                        <span>·</span>
                        <span>{selectedItem.source_node_name}</span>
                      </>
                    )}
                  </div>
                  <h2 className="text-base md:text-lg font-semibold tracking-tight text-zinc-100 mt-0.5">
                    {selectedItem.title}
                  </h2>
                </div>
              </div>

              <p className="text-sm leading-relaxed text-zinc-200 whitespace-pre-wrap">
                {selectedItem.body}
              </p>

              {selectedItem.command_preview && (
                <div className="rounded-xl border border-zinc-800 bg-zinc-950 p-3 space-y-1">
                  <div className="text-[0.6875rem] uppercase tracking-wider text-zinc-500">
                    Requested Input / Command
                  </div>
                  <pre className="font-mono text-xs text-zinc-200 whitespace-pre-wrap break-all">
                    {selectedItem.command_preview}
                  </pre>
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2 pt-1">
                {isPendingApproval && (
                  <>
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() =>
                        void handleResolveApproval(
                          selectedItem,
                          "approved_once",
                        )
                      }
                      className="inline-flex items-center gap-1.5 bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium min-h-10 px-4 py-2 rounded-full transition"
                    >
                      {isBusy ? (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      ) : (
                        <Check className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      Approve Once
                    </button>
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() =>
                        void handleResolveApproval(
                          selectedItem,
                          "approved_session",
                        )
                      }
                      className="inline-flex items-center gap-1.5 border border-violet-400/35 bg-violet-500/15 hover:bg-violet-500/25 disabled:opacity-50 text-violet-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                    >
                      Allow for Session
                    </button>
                    <button
                      type="button"
                      disabled={isBusy}
                      onClick={() =>
                        void handleResolveApproval(selectedItem, "denied")
                      }
                      className="inline-flex items-center gap-1.5 border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 disabled:opacity-50 text-rose-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                    >
                      <X className="h-3.5 w-3.5" aria-hidden="true" />
                      Deny
                    </button>
                  </>
                )}

                {selectedItem.deep_link.kind !== "inbox" && (
                  <button
                    type="button"
                    onClick={() => onNavigateDeepLink(selectedItem.deep_link)}
                    className={
                      isPendingApproval
                        ? "inline-flex items-center gap-1.5 border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                        : "inline-flex items-center gap-1.5 bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium min-h-10 px-4 py-2 rounded-full transition"
                    }
                  >
                    <span>
                      {isPendingQuestion ? "Answer in Thread" : "Open Source"}
                    </span>
                    <ArrowUpRight className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}

                {!selectedItem.read_at && !isPendingApproval && (
                  <button
                    type="button"
                    disabled={isBusy}
                    onClick={() => void handleMarkRead(selectedItem)}
                    className="inline-flex items-center gap-1.5 border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition"
                  >
                    Mark Read
                  </button>
                )}

                <button
                  type="button"
                  disabled={isBusy}
                  onClick={() => void handleDelete(selectedItem)}
                  className="ml-auto inline-flex items-center gap-1.5 text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 disabled:opacity-50 text-xs px-3 py-1.5 rounded-full transition"
                >
                  <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  Delete
                </button>
              </div>
            </div>

            <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
              <div className="px-4 py-3 flex items-center justify-between gap-2">
                <span className="text-xs font-semibold text-zinc-200">
                  Delivery & Sync Details
                </span>
                <button
                  type="button"
                  onClick={onOpenNotificationSettings}
                  className="text-xs text-violet-300 hover:text-violet-200 transition"
                >
                  Configure alerts
                </button>
              </div>
              <div className="p-4 grid grid-cols-1 sm:grid-cols-2 gap-3 text-xs">
                <div>
                  <div className="text-[0.6875rem] uppercase tracking-wider text-zinc-500">
                    Destination
                  </div>
                  <div className="font-mono text-zinc-200 mt-0.5">
                    {describeDeepLink(selectedItem.deep_link)}
                  </div>
                </div>
                <div>
                  <div className="text-[0.6875rem] uppercase tracking-wider text-zinc-500">
                    Cross-Device Dismissal
                  </div>
                  <div className="text-zinc-300 mt-0.5">
                    {selectedItem.category === "approval" ||
                    selectedItem.category === "question"
                      ? "OS alert clears on paired peers as soon as resolved."
                      : selectedItem.category === "agent_turn"
                        ? "OS alert clears on paired peers when this thread is read."
                        : "Stored locally on this device."}
                  </div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    );
  };

  if (!isDesktop) {
    if (mobileDetailOpen && selectedItem) {
      return (
        <div className="flex-1 min-h-0 flex flex-col bg-zinc-950">
          {renderDetailPane()}
        </div>
      );
    }

    return (
      <div className="flex-1 min-h-0 flex flex-col bg-zinc-950">
        <header className="safe-top pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <button
              type="button"
              onClick={onOpenMobileNav}
              className="relative h-11 w-11 -ml-1.5 rounded-full hover:bg-zinc-800/70 text-zinc-200 flex items-center justify-center shrink-0 transition"
              aria-label="Open Symphony menu"
            >
              <ArrowLeft className="h-5 w-5" aria-hidden="true" />
              {hasMobileNavActivity && (
                <span className="absolute top-2.5 right-2.5 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
              )}
            </button>
            <div className="min-w-0">
              <h1 className="text-sm font-semibold text-zinc-100 truncate">
                Inbox
              </h1>
              <div className="text-[0.6875rem] font-mono text-zinc-400 truncate">
                {counts.unread} unread
                {counts.actions > 0 ? ` · ${counts.actions} action` : ""}
              </div>
            </div>
          </div>
          <button
            type="button"
            onClick={onOpenNotificationSettings}
            className="touch-target h-9 w-9 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-zinc-300 flex items-center justify-center shrink-0 transition"
            aria-label="Notification preferences"
            title="Notification preferences"
          >
            <Settings className="h-4 w-4" aria-hidden="true" />
          </button>
        </header>
        <div className="flex-1 min-h-0 flex flex-col">{renderRailContent()}</div>
      </div>
    );
  }

  return (
    <div
      ref={containerRef}
      className={`flex-1 min-h-0 flex bg-zinc-950 ${
        isDraggingRail ? "select-none" : ""
      }`}
    >
      {railOpen && (
        <>
          <aside
            style={{ width: `${railWidth}px` }}
            className="shrink-0 bg-zinc-900/35 border-r border-zinc-800/80 flex flex-col min-h-0"
          >
            {renderRailContent()}
          </aside>
          <div
            role="separator"
            tabIndex={0}
            aria-orientation="vertical"
            aria-label="Resize Inbox rail"
            aria-valuemin={RAIL_MIN_WIDTH}
            aria-valuemax={RAIL_MAX_WIDTH}
            aria-valuenow={railWidth}
            onPointerDown={handleSeparatorPointerDown}
            onPointerMove={handleSeparatorPointerMove}
            onPointerUp={handleSeparatorPointerUp}
            onDoubleClick={handleSeparatorReset}
            onKeyDown={handleSeparatorKeyDown}
            className="w-1 shrink-0 cursor-col-resize hover:bg-violet-500/40 focus-visible:bg-violet-500/50 transition-colors"
            title="Drag to resize rail (double-click to reset)"
          />
        </>
      )}
      {renderDetailPane()}
    </div>
  );
}
