import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertTriangle,
  ArrowLeft,
  Brain,
  Check,
  Eye,
  Loader2,
  Pencil,
  Plus,
  RotateCcw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import {
  clearWorkspaceMemories,
  deleteWorkspaceMemory,
  listWorkspaceMemories,
  subscribeWorkspaceMemoryEvents,
  upsertWorkspaceMemory,
} from "../../api";
import type { WorkspaceMemory } from "../../types";
import { MarkdownContent } from "../MarkdownContent";
import { InlineConfirm } from "../ui/InlineConfirm";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../../hooks/useAndroidBackHandler";

const NEW_NOTE_ID = "__new__";

export interface MemoryWorkspaceHandle {
  /** Attempts to close (e.g. modal backdrop/X click). Guards unsaved edits. */
  requestClose: () => void;
  /** Reloads memories from daemon. */
  reload: () => Promise<void>;
}

export interface MemoryWorkspaceProps {
  daemonPort: number;
  workspaceId: string | null;
  workspaceName: string | null;
  variant?: "standalone" | "modal" | "inline";
  onStatusNotice?: (message: string) => void;
  onCountChange?: (count: number) => void;
  onRequestClose?: () => void;
}

function formatRelativeTime(iso: string): string {
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return "just now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  return `${days}d ago`;
}

function normalizeTag(raw: string): string {
  return raw.trim().replace(/^#+/, "").trim();
}

export const MemoryWorkspace = forwardRef<
  MemoryWorkspaceHandle,
  MemoryWorkspaceProps
>(function MemoryWorkspace(
  {
    daemonPort,
    workspaceId,
    workspaceName,
    variant = "standalone",
    onStatusNotice,
    onCountChange,
    onRequestClose,
  },
  ref,
) {
  const [memories, setMemories] = useState<WorkspaceMemory[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Filter & selection state
  const [searchQuery, setSearchQuery] = useState("");
  const [activeTag, setActiveTag] = useState<string>("all");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);

  // Direct editor state
  const [draftKey, setDraftKey] = useState("");
  const [draftContent, setDraftContent] = useState("");
  const [draftTags, setDraftTags] = useState<string[]>([]);
  const [tagInput, setTagInput] = useState("");
  const [editorMode, setEditorMode] = useState<"edit" | "preview">("preview");
  const [saving, setSaving] = useState(false);

  // Confirmations & unsaved-changes guard
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [pendingAction, setPendingAction] = useState<(() => void) | null>(null);

  const keyInputRef = useRef<HTMLInputElement | null>(null);
  const onCountChangeRef = useRef(onCountChange);
  onCountChangeRef.current = onCountChange;

  const selectedMemory = useMemo(
    () =>
      selectedId && selectedId !== NEW_NOTE_ID
        ? memories.find((m) => m.id === selectedId) ?? null
        : null,
    [memories, selectedId],
  );

  const applySelectionToDraft = useCallback(
    (nextId: string | null, list: WorkspaceMemory[]) => {
      setSelectedId(nextId);
      setConfirmDelete(false);
      setPendingAction(null);
      setTagInput("");
      setError(null);
      if (nextId === NEW_NOTE_ID) {
        setDraftKey("");
        setDraftContent("");
        setDraftTags([]);
        setEditorMode("edit");
      } else if (nextId) {
        const found = list.find((m) => m.id === nextId);
        if (found) {
          setDraftKey(found.key);
          setDraftContent(found.content);
          setDraftTags([...found.tags]);
        }
      } else {
        setDraftKey("");
        setDraftContent("");
        setDraftTags([]);
      }
    },
    [],
  );

  const loadMemories = useCallback(
    async (preferSelectId?: string | null) => {
      if (!workspaceId) {
        setMemories([]);
        onCountChangeRef.current?.(0);
        applySelectionToDraft(null, []);
        return;
      }
      setLoading(true);
      setError(null);
      try {
        const ws = await listWorkspaceMemories(daemonPort, workspaceId);
        setMemories(ws);
        onCountChangeRef.current?.(ws.length);

        const targetId =
          preferSelectId !== undefined
            ? preferSelectId
            : selectedId &&
                selectedId !== NEW_NOTE_ID &&
                ws.some((m) => m.id === selectedId)
              ? selectedId
              : ws[0]?.id ?? null;

        applySelectionToDraft(targetId, ws);
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setLoading(false);
      }
    },
    [daemonPort, workspaceId, applySelectionToDraft, selectedId],
  );

  // Reset & reload whenever workspaceId changes
  useEffect(() => {
    setSearchQuery("");
    setActiveTag("all");
    setConfirmClear(false);
    setConfirmDelete(false);
    setPendingAction(null);
    setMobileDetailOpen(false);
    if (!workspaceId) {
      setMemories([]);
      onCountChangeRef.current?.(0);
      applySelectionToDraft(null, []);
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError(null);
    void listWorkspaceMemories(daemonPort, workspaceId)
      .then((ws) => {
        if (cancelled) return;
        setMemories(ws);
        onCountChangeRef.current?.(ws.length);
        applySelectionToDraft(ws[0]?.id ?? null, ws);
      })
      .catch((e) => {
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [daemonPort, workspaceId, applySelectionToDraft]);

  const effectiveTags = useMemo(() => {
    const pending = normalizeTag(tagInput);
    if (pending && !draftTags.includes(pending)) {
      return [...draftTags, pending];
    }
    return draftTags;
  }, [draftTags, tagInput]);

  const isDirty = useMemo(() => {
    if (selectedId === NEW_NOTE_ID) {
      return (
        draftKey.trim() !== "" ||
        draftContent.trim() !== "" ||
        effectiveTags.length > 0
      );
    }
    if (!selectedMemory) return false;
    return (
      draftKey !== selectedMemory.key ||
      draftContent !== selectedMemory.content ||
      effectiveTags.join("\0") !== selectedMemory.tags.join("\0")
    );
  }, [selectedId, selectedMemory, draftKey, draftContent, effectiveTags]);

  const isDirtyRef = useRef(isDirty);
  isDirtyRef.current = isDirty;
  const selectedIdRef = useRef(selectedId);
  selectedIdRef.current = selectedId;

  // Live-refresh when a peer or agent updates this workspace's memories over the mesh.
  useEffect(() => {
    if (!workspaceId) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeWorkspaceMemoryEvents(({ workspace_id }) => {
      if (!active || workspace_id !== workspaceId) return;
      void listWorkspaceMemories(daemonPort, workspaceId)
        .then((ws) => {
          if (!active) return;
          setMemories(ws);
          onCountChangeRef.current?.(ws.length);
          if (!isDirtyRef.current) {
            const currentId = selectedIdRef.current;
            const nextId =
              currentId &&
              currentId !== NEW_NOTE_ID &&
              ws.some((m) => m.id === currentId)
                ? currentId
                : ws[0]?.id ?? null;
            applySelectionToDraft(nextId, ws);
          }
        })
        .catch(() => {
          // Ignore transient refresh failures during background sync.
        });
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [daemonPort, workspaceId, applySelectionToDraft]);

  const duplicateKeyCollision = useMemo(() => {
    const trimmed = draftKey.trim();
    if (!trimmed) return false;
    return memories.some((m) => m.key === trimmed && m.id !== selectedId);
  }, [memories, draftKey, selectedId]);

  const availableTags = useMemo(() => {
    const set = new Set<string>();
    for (const m of memories) {
      for (const t of m.tags) {
        if (t.trim()) set.add(t.trim());
      }
    }
    return Array.from(set).sort((a, b) => a.localeCompare(b));
  }, [memories]);

  // Reset activeTag if it no longer exists
  useEffect(() => {
    if (activeTag !== "all" && !availableTags.includes(activeTag)) {
      setActiveTag("all");
    }
  }, [activeTag, availableTags]);

  const filteredItems = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return memories.filter((m) => {
      if (activeTag !== "all" && !m.tags.includes(activeTag)) return false;
      if (!q) return true;
      return (
        m.key.toLowerCase().includes(q) ||
        m.content.toLowerCase().includes(q) ||
        m.tags.some((t) => t.toLowerCase().includes(q))
      );
    });
  }, [memories, searchQuery, activeTag]);

  const attemptAction = useCallback(
    (action: () => void) => {
      if (isDirty) {
        setConfirmDelete(false);
        setPendingAction(() => action);
      } else {
        action();
      }
    },
    [isDirty],
  );

  const handleSave = useCallback(async () => {
    const key = draftKey.trim();
    const content = draftContent.trim();
    if (!key || !content) {
      setError("Both key and content are required.");
      return;
    }
    if (!workspaceId) {
      setError("Select a project workspace before saving memory.");
      return;
    }

    const finalTags = effectiveTags;
    setSaving(true);
    setError(null);
    try {
      const saved = await upsertWorkspaceMemory(
        daemonPort,
        workspaceId,
        key,
        content,
        finalTags,
      );
      if (selectedMemory && selectedMemory.key !== key) {
        await deleteWorkspaceMemory(daemonPort, workspaceId, selectedMemory.id);
      }
      setTagInput("");
      setPendingAction(null);
      onStatusNotice?.(`Saved workspace memory "${saved.key}".`);

      const updated = await listWorkspaceMemories(daemonPort, workspaceId);
      setMemories(updated);
      onCountChange?.(updated.length);
      const nextTarget =
        updated.find((m) => m.id === saved.id)?.id ??
        updated.find((m) => m.key === saved.key)?.id ??
        updated[0]?.id ??
        null;
      applySelectionToDraft(nextTarget, updated);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }, [
    draftKey,
    draftContent,
    workspaceId,
    effectiveTags,
    daemonPort,
    selectedMemory,
    onStatusNotice,
    onCountChange,
    applySelectionToDraft,
  ]);

  const handleDeleteCurrent = useCallback(async () => {
    if (!workspaceId || !selectedMemory) return;
    setDeleting(true);
    setError(null);
    try {
      await deleteWorkspaceMemory(daemonPort, workspaceId, selectedMemory.id);
      const remaining = memories.filter((m) => m.id !== selectedMemory.id);
      setMemories(remaining);
      onCountChange?.(remaining.length);
      setConfirmDelete(false);
      setMobileDetailOpen(false);
      applySelectionToDraft(remaining[0]?.id ?? null, remaining);
      onStatusNotice?.(`Deleted workspace memory "${selectedMemory.key}".`);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setDeleting(false);
    }
  }, [
    workspaceId,
    selectedMemory,
    daemonPort,
    memories,
    onCountChange,
    applySelectionToDraft,
    onStatusNotice,
  ]);

  const handleClearAll = useCallback(async () => {
    if (!workspaceId) return;
    setClearing(true);
    setError(null);
    try {
      const res = await clearWorkspaceMemories(daemonPort, workspaceId);
      setMemories([]);
      onCountChange?.(0);
      setConfirmClear(false);
      setMobileDetailOpen(false);
      applySelectionToDraft(null, []);
      onStatusNotice?.(
        `Cleared ${res.cleared} workspace memory note${res.cleared === 1 ? "" : "s"}${workspaceName ? ` for ${workspaceName}` : ""}.`,
      );
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setClearing(false);
    }
  }, [
    workspaceId,
    daemonPort,
    onCountChange,
    applySelectionToDraft,
    onStatusNotice,
    workspaceName,
  ]);

  const handleRevert = useCallback(() => {
    if (selectedId === NEW_NOTE_ID) {
      applySelectionToDraft(memories[0]?.id ?? null, memories);
      setMobileDetailOpen(false);
    } else {
      applySelectionToDraft(selectedId, memories);
    }
  }, [selectedId, memories, applySelectionToDraft]);

  const handleStartNew = useCallback(() => {
    attemptAction(() => {
      applySelectionToDraft(NEW_NOTE_ID, memories);
      setMobileDetailOpen(true);
      window.setTimeout(() => keyInputRef.current?.focus(), 0);
    });
  }, [attemptAction, applySelectionToDraft, memories]);

  const handleRequestClose = useCallback(() => {
    if (confirmDelete) {
      setConfirmDelete(false);
      return;
    }
    if (confirmClear) {
      setConfirmClear(false);
      return;
    }
    if (pendingAction) {
      setPendingAction(null);
      return;
    }
    if (isDirty) {
      if ((variant === "modal" || variant === "inline") && onRequestClose) {
        setPendingAction(() => () => onRequestClose());
      } else {
        setPendingAction(() => () => handleRevert());
      }
      return;
    }
    onRequestClose?.();
  }, [
    confirmDelete,
    confirmClear,
    pendingAction,
    isDirty,
    variant,
    onRequestClose,
    handleRevert,
  ]);

  useImperativeHandle(
    ref,
    () => ({
      requestClose: handleRequestClose,
      reload: () => loadMemories(),
    }),
    [handleRequestClose, loadMemories],
  );

  // Keyboard shortcuts: Cmd/Ctrl+Enter to save, Esc for layered dismissal/guard
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        if (
          selectedId &&
          !saving &&
          draftKey.trim() &&
          draftContent.trim() &&
          isDirty
        ) {
          e.preventDefault();
          void handleSave();
        }
      } else if (e.key === "Escape") {
        if (
          confirmDelete ||
          confirmClear ||
          pendingAction ||
          isDirty ||
          ((variant === "modal" || variant === "inline") && onRequestClose)
        ) {
          e.preventDefault();
          handleRequestClose();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    selectedId,
    saving,
    draftKey,
    draftContent,
    isDirty,
    handleSave,
    confirmDelete,
    confirmClear,
    pendingAction,
    variant,
    onRequestClose,
    handleRequestClose,
  ]);

  const commitTagInput = () => {
    const parts = tagInput
      .split(",")
      .map(normalizeTag)
      .filter(Boolean);
    if (parts.length === 0) {
      setTagInput("");
      return;
    }
    setDraftTags((prev) => {
      const next = [...prev];
      for (const p of parts) {
        if (!next.includes(p)) next.push(p);
      }
      return next;
    });
    setTagInput("");
  };

  const workspaceUnavailable = !workspaceId;
  const totalCount = memories.length;
  const approxTokens =
    draftContent.length === 0 ? 0 : Math.max(1, Math.ceil(draftContent.length / 4));
  const isModal = variant === "modal" || variant === "inline";

  // Breakpoint for master-detail split: md in modal (wider container), lg in standalone view
  const showDetailOnMobile = mobileDetailOpen && Boolean(selectedId);
  const isCompactMemoryViewport = useMediaQuery(
    isModal ? "(max-width: 767px)" : "(max-width: 1023px)",
  );

  useAndroidBackHandler(
    Boolean(confirmDelete || confirmClear || pendingAction || isDirty),
    () => {
      handleRequestClose();
    },
    BACK_PRIORITY.INLINE_EDITOR,
  );

  useAndroidBackHandler(
    isCompactMemoryViewport && showDetailOnMobile,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.NESTED_DETAIL,
  );

  return (
    <div
      className={`flex flex-col min-h-0 ${
        isModal
          ? "flex-1"
          : "rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden"
      }`}
    >
      {/* Error Banner */}
      {error && (
        <div
          id="memory-workspace-error"
          role="alert"
          className="px-4 py-2 border-b border-rose-500/30 bg-rose-500/10 text-xs text-rose-200 flex items-center justify-between gap-2 shrink-0"
        >
          <span>{error}</span>
          <button
            type="button"
            onClick={() => setError(null)}
            className="text-rose-300 hover:text-rose-100 shrink-0"
            aria-label="Dismiss error"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      )}

      {workspaceUnavailable ? (
        <div className="py-14 px-6 text-center space-y-2">
          <div className="h-9 w-9 mx-auto rounded-xl border border-zinc-800 bg-zinc-950/70 text-zinc-500 flex items-center justify-center">
            <Brain className="h-4 w-4" aria-hidden="true" />
          </div>
          <p className="text-xs font-medium text-zinc-300">
            No active project workspace selected
          </p>
          <p className="text-[0.6875rem] text-zinc-500 max-w-sm mx-auto">
            Select a registered project workspace in Orchestrate to view and edit
            shared workspace memory notes.
          </p>
        </div>
      ) : (
        <div
          className={`grid grid-cols-1 ${
            isModal ? "md:grid-cols-12 flex-1 min-h-0" : "lg:grid-cols-12 min-h-[540px]"
          }`}
        >
          {/* LEFT RAIL: Master List */}
          <div
            className={`${
              isModal
                ? `md:col-span-5 md:border-r md:border-zinc-800 ${showDetailOnMobile ? "hidden md:flex" : "flex"}`
                : `lg:col-span-5 lg:border-r lg:border-zinc-800 ${showDetailOnMobile ? "hidden lg:flex" : "flex"}`
            } flex-col min-w-0 min-h-0 bg-zinc-950/25`}
          >
            {/* Search + New + Tag Filter Chips */}
            <div className="p-3 border-b border-zinc-800/80 space-y-2 shrink-0">
              <div className="flex items-center gap-2">
                <div className="relative flex-1 min-w-0">
                  <label htmlFor="memory-search-input" className="sr-only">
                    Search memory notes
                  </label>
                  <Search
                    className="h-3.5 w-3.5 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none"
                    aria-hidden="true"
                  />
                  <input
                    id="memory-search-input"
                    type="text"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder="Search keys, content, tags…"
                    className="w-full pl-8 pr-7 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60"
                  />
                  {searchQuery && (
                    <button
                      type="button"
                      onClick={() => setSearchQuery("")}
                      aria-label="Clear search"
                      className="absolute right-2 top-1/2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                    >
                      <X className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  )}
                </div>
                <button
                  type="button"
                  onClick={handleStartNew}
                  className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New
                </button>
              </div>

              {/* Tag Filter Rail */}
              {availableTags.length > 0 && (
                <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar pb-0.5">
                  <button
                    type="button"
                    onClick={() => setActiveTag("all")}
                    className={`px-2 py-0.5 rounded-full text-[0.6875rem] font-mono whitespace-nowrap border transition ${
                      activeTag === "all"
                        ? "bg-violet-500/15 text-violet-200 border-violet-400/35 font-medium"
                        : "bg-zinc-950/60 text-zinc-400 border-zinc-800 hover:text-zinc-200"
                    }`}
                  >
                    All
                  </button>
                  {availableTags.map((tag) => (
                    <button
                      key={tag}
                      type="button"
                      onClick={() =>
                        setActiveTag((prev) => (prev === tag ? "all" : tag))
                      }
                      className={`px-2 py-0.5 rounded-full text-[0.6875rem] font-mono whitespace-nowrap border transition ${
                        activeTag === tag
                          ? "bg-violet-500/15 text-violet-200 border-violet-400/35 font-medium"
                          : "bg-zinc-950/60 text-zinc-400 border-zinc-800 hover:text-zinc-200"
                      }`}
                    >
                      #{tag}
                    </button>
                  ))}
                </div>
              )}
            </div>

            {/* Scrollable List */}
            <div
              className={`flex-1 overflow-y-auto divide-y divide-zinc-800/80 ${
                isModal ? "min-h-0" : "max-h-[520px]"
              }`}
            >
              {loading ? (
                <div className="py-12 flex items-center justify-center gap-2 text-xs text-zinc-400">
                  <Loader2
                    className="h-4 w-4 animate-spin text-violet-400"
                    aria-hidden="true"
                  />
                  Loading memories…
                </div>
              ) : (
                <>
                  {/* New Draft Row */}
                  {selectedId === NEW_NOTE_ID && (
                    <div className="px-3.5 py-3 bg-violet-500/15 border-l-2 border-l-violet-500 space-y-1">
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-mono text-xs font-semibold text-violet-200 truncate">
                          {draftKey.trim() || "untitled-note"}
                        </span>
                        <span className="text-[0.625rem] font-medium uppercase tracking-wider text-violet-300 shrink-0">
                          New
                        </span>
                      </div>
                      <p className="text-xs text-zinc-400 line-clamp-2 leading-relaxed">
                        {draftContent.trim() || "Drafting new workspace memory…"}
                      </p>
                    </div>
                  )}

                  {filteredItems.length === 0 && selectedId !== NEW_NOTE_ID ? (
                    <div className="py-12 px-4 text-center space-y-1.5">
                      <p className="text-xs text-zinc-300 font-medium">
                        {searchQuery.trim() || activeTag !== "all"
                          ? "No memory notes match your filter."
                          : "No saved workspace memories yet."}
                      </p>
                      <p className="text-[0.6875rem] text-zinc-500 max-w-xs mx-auto">
                        {searchQuery.trim() || activeTag !== "all"
                          ? "Try clearing your search or tag filter."
                          : "Notes persist across all chats, goals, and scheduled runs in this workspace."}
                      </p>
                    </div>
                  ) : (
                    filteredItems.map((item) => {
                      const isSelected = selectedId === item.id;
                      const showDirtyDot = isSelected && isDirty;
                      return (
                        <button
                          key={item.id}
                          type="button"
                          onClick={() => {
                            if (selectedId === item.id) {
                              setMobileDetailOpen(true);
                              return;
                            }
                            attemptAction(() => {
                              applySelectionToDraft(item.id, memories);
                              setMobileDetailOpen(true);
                            });
                          }}
                          className={`w-full text-left px-3.5 py-3 space-y-1.5 transition block border-l-2 ${
                            isSelected
                              ? "bg-violet-500/15 border-l-violet-500"
                              : "border-l-transparent hover:bg-zinc-900/60"
                          }`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span
                              className={`font-mono text-xs font-medium truncate flex items-center gap-1.5 ${
                                isSelected ? "text-violet-100" : "text-zinc-100"
                              }`}
                            >
                              {showDirtyDot && (
                                <span
                                  className="h-1.5 w-1.5 rounded-full bg-amber-400 shrink-0"
                                  title="Unsaved changes"
                                />
                              )}
                              <span className="truncate">{item.key}</span>
                            </span>
                            <span className="text-[0.6875rem] text-zinc-500 shrink-0">
                              {formatRelativeTime(item.updated_at)}
                            </span>
                          </div>
                          <p className="text-xs text-zinc-400 line-clamp-2 leading-relaxed break-words">
                            {item.content}
                          </p>
                          {item.tags.length > 0 && (
                            <div className="flex flex-wrap items-center gap-1 pt-0.5">
                              {item.tags.slice(0, 3).map((tag) => (
                                <span
                                  key={tag}
                                  className="px-1.5 py-0.5 rounded bg-zinc-900 border border-zinc-800 text-zinc-400 text-[0.625rem] font-mono"
                                >
                                  #{tag}
                                </span>
                              ))}
                              {item.tags.length > 3 && (
                                <span className="text-[0.625rem] text-zinc-500 font-mono">
                                  +{item.tags.length - 3}
                                </span>
                              )}
                            </div>
                          )}
                        </button>
                      );
                    })
                  )}
                </>
              )}
            </div>

            {/* List Footer */}
            {confirmClear ? (
              <InlineConfirm
                variant="bar"
                prompt={`Clear all ${totalCount} note${totalCount === 1 ? "" : "s"}${workspaceName ? ` for ${workspaceName}` : ""}?`}
                confirmLabel="Clear all"
                busy={clearing}
                onConfirm={() => void handleClearAll()}
                onCancel={() => setConfirmClear(false)}
              />
            ) : (
              <div className="px-3.5 py-2.5 border-t border-zinc-800/80 bg-zinc-950/40 flex items-center justify-between gap-2 text-[0.6875rem] text-zinc-400 shrink-0">
                <span className="truncate">
                  {totalCount} note{totalCount === 1 ? "" : "s"}
                  {workspaceName ? ` · ${workspaceName}` : ""}
                </span>
                {totalCount > 0 && (
                  <button
                    type="button"
                    onClick={() => setConfirmClear(true)}
                    className="inline-flex items-center gap-1 text-xs text-rose-300 hover:text-rose-200 transition shrink-0"
                  >
                    <Trash2 className="h-3 w-3" aria-hidden="true" />
                    Clear All
                  </button>
                )}
              </div>
            )}
          </div>

          {/* RIGHT PANE: Direct Editor */}
          <div
            className={`${
              isModal
                ? `md:col-span-7 ${showDetailOnMobile ? "flex" : "hidden md:flex"}`
                : `lg:col-span-7 ${showDetailOnMobile ? "flex" : "hidden lg:flex"}`
            } flex-col min-w-0 min-h-0 bg-zinc-950/15`}
          >
            {/* Mobile Back Bar */}
            <div
              className={`${
                isModal ? "md:hidden" : "lg:hidden"
              } px-3.5 py-2 border-b border-zinc-800 bg-zinc-900/80 flex items-center justify-between gap-2 shrink-0`}
            >
              <button
                type="button"
                onClick={() =>
                  attemptAction(() => {
                    if (selectedId === NEW_NOTE_ID) {
                      applySelectionToDraft(memories[0]?.id ?? null, memories);
                    }
                    setMobileDetailOpen(false);
                  })
                }
                className="inline-flex items-center gap-1.5 text-xs font-medium text-violet-300 hover:text-violet-200"
              >
                <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
                Back to memories
              </button>
              <span className="text-[0.6875rem] text-zinc-400">
                {isDirty ? "Unsaved" : "Saved"}
              </span>
            </div>

            {/* Unsaved-Changes Guard Banner */}
            {pendingAction && (
              <div
                role="alert"
                className="px-4 py-2.5 border-b border-amber-400/35 bg-amber-500/15 flex flex-wrap items-center justify-between gap-2 text-xs shrink-0"
              >
                <span className="text-amber-200 font-medium">
                  You have unsaved changes to this note.
                </span>
                <div className="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    onClick={() => setPendingAction(null)}
                    className="px-2.5 py-1 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs transition"
                  >
                    Keep editing
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      const fn = pendingAction;
                      setPendingAction(null);
                      fn();
                    }}
                    className="px-2.5 py-1 rounded-full bg-rose-600 hover:bg-rose-500 text-white text-xs font-medium transition"
                  >
                    Discard &amp; continue
                  </button>
                </div>
              </div>
            )}

            {/* Single-Note Delete Confirmation Banner */}
            {confirmDelete && selectedMemory && (
              <InlineConfirm
                variant="bar"
                className="border-t-0 border-b border-rose-500/30"
                prompt={`Delete workspace memory "${selectedMemory.key}"?`}
                confirmLabel="Delete note"
                busy={deleting}
                onConfirm={() => void handleDeleteCurrent()}
                onCancel={() => setConfirmDelete(false)}
              />
            )}

            {!selectedId ? (
              <div className="flex-1 flex flex-col items-center justify-center p-8 text-center space-y-2.5">
                <div className="h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-950/70 text-zinc-500 flex items-center justify-center">
                  <Brain className="h-4 w-4" aria-hidden="true" />
                </div>
                <p className="text-xs font-medium text-zinc-200">
                  {totalCount === 0
                    ? "Create your first workspace memory"
                    : "Select a memory note to edit"}
                </p>
                <p className="text-[0.6875rem] text-zinc-500 max-w-xs">
                  Workspace notes are injected into agent context across chats,
                  goals, and scheduled automations.
                </p>
                <button
                  type="button"
                  onClick={handleStartNew}
                  className="mt-1 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New Memory Note
                </button>
              </div>
            ) : (
              <div className="flex-1 flex flex-col min-h-0">
                {/* Key & Controls Header */}
                <div className="px-4 py-3 border-b border-zinc-800/80 space-y-2.5 shrink-0">
                  <div className="flex flex-wrap items-end justify-between gap-2">
                    <div className="flex-1 min-w-[180px]">
                      <div className="flex items-center justify-between gap-2 mb-1">
                        <label
                          htmlFor="memory-editor-key"
                          className="text-[0.6875rem] font-medium uppercase tracking-wider text-zinc-500"
                        >
                          Key
                        </label>
                        {selectedMemory && (
                          <span className="text-[0.6875rem] text-zinc-500">
                            Updated {formatRelativeTime(selectedMemory.updated_at)}
                          </span>
                        )}
                      </div>
                      <input
                        ref={keyInputRef}
                        id="memory-editor-key"
                        type="text"
                        value={draftKey}
                        onChange={(e) => setDraftKey(e.target.value)}
                        aria-describedby={
                          error ? "memory-workspace-error" : undefined
                        }
                        placeholder="e.g. architecture, test-setup"
                        className="w-full px-2.5 py-1.5 rounded-lg border border-zinc-700 bg-zinc-950 font-mono text-xs font-medium text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60"
                      />
                    </div>

                    <div className="flex items-center gap-1.5 shrink-0">
                      {/* Edit / Preview Toggle */}
                      <div className="inline-flex rounded-full border border-zinc-800 bg-zinc-950 p-0.5">
                        <button
                          type="button"
                          onClick={() => setEditorMode("edit")}
                          className={`inline-flex items-center gap-1 px-2 py-1 rounded-full text-xs font-medium transition ${
                            editorMode === "edit"
                              ? "bg-violet-500/20 text-violet-200"
                              : "text-zinc-400 hover:text-zinc-200"
                          }`}
                        >
                          <Pencil className="h-3 w-3" aria-hidden="true" />
                          Edit
                        </button>
                        <button
                          type="button"
                          onClick={() => setEditorMode("preview")}
                          className={`inline-flex items-center gap-1 px-2 py-1 rounded-full text-xs font-medium transition ${
                            editorMode === "preview"
                              ? "bg-violet-500/20 text-violet-200"
                              : "text-zinc-400 hover:text-zinc-200"
                          }`}
                        >
                          <Eye className="h-3 w-3" aria-hidden="true" />
                          Preview
                        </button>
                      </div>

                      {selectedMemory && (
                        <button
                          type="button"
                          onClick={() => setConfirmDelete(true)}
                          disabled={deleting}
                          title="Delete note"
                          aria-label={`Delete ${selectedMemory.key}`}
                          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-full border border-rose-500/30 bg-rose-500/10 hover:bg-rose-500/20 text-rose-300 text-xs font-medium transition"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          <span className="hidden sm:inline">Delete</span>
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Duplicate key warning */}
                  {duplicateKeyCollision && (
                    <div className="flex items-center gap-1.5 text-[0.6875rem] text-amber-300">
                      <AlertTriangle
                        className="h-3.5 w-3.5 shrink-0"
                        aria-hidden="true"
                      />
                      <span>
                        Another note already uses this key — saving will overwrite it.
                      </span>
                    </div>
                  )}

                  {/* Interactive Tag Chips Input */}
                  <div className="flex flex-wrap items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950 focus-within:border-violet-500/60 min-h-[34px]">
                    <span className="text-[0.6875rem] text-zinc-500 mr-0.5">
                      Tags:
                    </span>
                    {draftTags.map((tag) => (
                      <span
                        key={tag}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-200 border border-violet-400/30 text-[0.6875rem] font-mono"
                      >
                        #{tag}
                        <button
                          type="button"
                          onClick={() =>
                            setDraftTags((prev) => prev.filter((t) => t !== tag))
                          }
                          aria-label={`Remove tag ${tag}`}
                          className="text-violet-300 hover:text-violet-100"
                        >
                          <X className="h-2.5 w-2.5" aria-hidden="true" />
                        </button>
                      </span>
                    ))}
                    <label htmlFor="memory-editor-tag-input" className="sr-only">
                      Add tag
                    </label>
                    <input
                      id="memory-editor-tag-input"
                      type="text"
                      value={tagInput}
                      onChange={(e) => setTagInput(e.target.value)}
                      onBlur={commitTagInput}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === ",") {
                          if (tagInput.trim()) {
                            e.preventDefault();
                            commitTagInput();
                          }
                        } else if (
                          e.key === "Backspace" &&
                          !tagInput &&
                          draftTags.length > 0
                        ) {
                          setDraftTags((prev) => prev.slice(0, -1));
                        }
                      }}
                      placeholder={
                        draftTags.length === 0
                          ? "Add tag + Enter…"
                          : "Add tag…"
                      }
                      className="flex-1 min-w-[96px] bg-transparent text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none"
                    />
                  </div>
                </div>

                {/* Content Area (Full-height Editor or Markdown Preview) */}
                <div className="flex-1 p-4 flex flex-col min-h-[220px] overflow-hidden">
                  {editorMode === "edit" ? (
                    <>
                      <label htmlFor="memory-editor-content" className="sr-only">
                        Memory note content
                      </label>
                      <textarea
                        id="memory-editor-content"
                        value={draftContent}
                        onChange={(e) => setDraftContent(e.target.value)}
                        aria-describedby={
                          error ? "memory-workspace-error" : undefined
                        }
                        placeholder="Write concise technical notes, project conventions, or gotchas for agents…"
                        className="flex-1 w-full min-h-[200px] p-3 rounded-xl border border-zinc-800 bg-zinc-950 text-xs leading-relaxed text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60 resize-none"
                      />
                    </>
                  ) : (
                    <div className="flex-1 w-full min-h-[200px] p-3.5 rounded-xl border border-zinc-800 bg-zinc-950/60 overflow-y-auto">
                      {draftContent.trim() ? (
                        <MarkdownContent content={draftContent} compact />
                      ) : (
                        <p className="text-xs text-zinc-500 italic">
                          Nothing to preview yet.
                        </p>
                      )}
                    </div>
                  )}
                </div>

                {/* Sticky Editor Footer */}
                <div className="px-4 py-2.5 border-t border-zinc-800/80 bg-zinc-950/40 flex flex-wrap items-center justify-between gap-2 shrink-0">
                  <div className="flex items-center gap-2 text-[0.6875rem] text-zinc-400">
                    <span className="inline-flex items-center gap-1.5">
                      <span
                        className={`h-1.5 w-1.5 rounded-full ${
                          isDirty ? "bg-amber-400" : "bg-emerald-400"
                        }`}
                      />
                      <span className={isDirty ? "text-amber-300 font-medium" : ""}>
                        {isDirty ? "Unsaved changes" : "Saved"}
                      </span>
                    </span>
                    <span className="text-zinc-600">·</span>
                    <span className="font-mono tabular-nums text-zinc-500">
                      {draftContent.length} chars (~{approxTokens} tok)
                    </span>
                  </div>

                  <div className="flex items-center gap-1.5">
                    {isDirty && (
                      <button
                        type="button"
                        disabled={saving}
                        onClick={handleRevert}
                        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-40 text-zinc-300 text-xs transition"
                      >
                        <RotateCcw className="h-3 w-3" aria-hidden="true" />
                        Revert
                      </button>
                    )}
                    <button
                      type="button"
                      disabled={
                        saving ||
                        !draftKey.trim() ||
                        !draftContent.trim() ||
                        !isDirty
                      }
                      onClick={() => void handleSave()}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition"
                    >
                      {saving ? (
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      ) : (
                        <Check className="h-3.5 w-3.5" aria-hidden="true" />
                      )}
                      Save
                      <span className="hidden sm:inline text-[0.625rem] opacity-75 font-mono">
                        ⌘↵
                      </span>
                    </button>
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
});
