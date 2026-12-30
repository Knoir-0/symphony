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
  ArrowRight,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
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
import { HtmlPreviewFrame } from "../HtmlPreviewFrame";
import { MarkdownContent } from "../MarkdownContent";
import { InlineConfirm } from "../ui/InlineConfirm";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../../hooks/useAndroidBackHandler";

const NEW_NOTE_ID = "__new__";

interface CanonicalFolderMeta {
  id: string;
  label: string;
  dotClass: string;
  description: string;
  allowQuickClear: boolean;
}

const CANONICAL_FOLDERS: CanonicalFolderMeta[] = [
  {
    id: "plans",
    label: "plans/",
    dotClass: "bg-violet-400",
    description: "Active implementation plans — prune after build",
    allowQuickClear: true,
  },
  {
    id: "designs",
    label: "designs/",
    dotClass: "bg-amber-400",
    description: "Approved UI/UX specs & mockups — prune after build",
    allowQuickClear: true,
  },
  {
    id: "reports",
    label: "reports/",
    dotClass: "bg-zinc-400",
    description: "RCAs, audits & benchmarks — prune when stale",
    allowQuickClear: true,
  },
  {
    id: "context",
    label: "context/",
    dotClass: "bg-emerald-400",
    description: "Durable repo conventions, decisions & gotchas",
    allowQuickClear: false,
  },
];

const CANONICAL_FOLDER_ORDER = new Map(
  CANONICAL_FOLDERS.map((folder, index) => [folder.id, index]),
);

export interface MemoryHandoffRequest {
  mode: "plan" | "agent";
  prompt: string;
}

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
  onHandoff?: (handoff: MemoryHandoffRequest) => void;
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

function normalizeMemoryPath(raw: string): string {
  return raw
    .trim()
    .replace(/\\/g, "/")
    .split("/")
    .map((seg) => seg.trim())
    .filter(Boolean)
    .join("/");
}

function validateMemoryPath(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "Path is required.";
  if (/[\x00-\x1f\x7f]/.test(trimmed)) {
    return "Path must not contain control characters.";
  }
  const segments = trimmed
    .replace(/\\/g, "/")
    .split("/")
    .map((seg) => seg.trim())
    .filter(Boolean);
  if (segments.length === 0) return "Path is required.";
  if (segments.some((seg) => seg === "." || seg === "..")) {
    return "Path must not contain '.' or '..' segments.";
  }
  return null;
}

function topFolderOf(path: string): string {
  const idx = path.indexOf("/");
  return idx === -1 ? "" : path.slice(0, idx);
}

function relativePathInFolder(path: string): string {
  const idx = path.indexOf("/");
  return idx === -1 ? path : path.slice(idx + 1);
}

function fileExtensionOf(path: string): string {
  const base = path.slice(path.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  return dot === -1 ? "" : base.slice(dot + 1).toLowerCase();
}

function fileStemOf(path: string): string {
  const base = path.slice(path.lastIndexOf("/") + 1);
  const dot = base.lastIndexOf(".");
  return (dot === -1 ? base : base.slice(0, dot)).toLowerCase();
}

function compareMemoryPaths(a: WorkspaceMemory, b: WorkspaceMemory): number {
  const dirA = topFolderOf(a.key);
  const dirB = topFolderOf(b.key);
  const rankA = !dirA
    ? 99
    : (CANONICAL_FOLDER_ORDER.get(dirA) ?? 50);
  const rankB = !dirB
    ? 99
    : (CANONICAL_FOLDER_ORDER.get(dirB) ?? 50);
  if (rankA !== rankB) return rankA - rankB;
  return a.key.localeCompare(b.key);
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
    onHandoff,
  },
  ref,
) {
  const [memories, setMemories] = useState<WorkspaceMemory[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Filter, tree & selection state
  const [searchQuery, setSearchQuery] = useState("");
  const [activeTag, setActiveTag] = useState<string>("all");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const [collapsedFolders, setCollapsedFolders] = useState<
    Record<string, boolean>
  >({});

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
  const [confirmClearFolder, setConfirmClearFolder] = useState<string | null>(
    null,
  );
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
    (
      nextId: string | null,
      list: WorkspaceMemory[],
      newPrefix?: string,
    ) => {
      setSelectedId(nextId);
      setConfirmDelete(false);
      setPendingAction(null);
      setTagInput("");
      setError(null);
      if (nextId === NEW_NOTE_ID) {
        const prefix = newPrefix ?? "plans/";
        setDraftKey(prefix);
        setDraftContent("");
        setDraftTags(
          prefix === "plans/"
            ? ["plan"]
            : prefix === "designs/"
              ? ["design"]
              : [],
        );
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
        const ws = (await listWorkspaceMemories(daemonPort, workspaceId)).sort(
          compareMemoryPaths,
        );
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
    setConfirmClearFolder(null);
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
      .then((raw) => {
        if (cancelled) return;
        const ws = [...raw].sort(compareMemoryPaths);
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

  const normalizedDraftPath = useMemo(
    () => normalizeMemoryPath(draftKey),
    [draftKey],
  );

  const isDirty = useMemo(() => {
    if (selectedId === NEW_NOTE_ID) {
      return (
        normalizedDraftPath !== "" ||
        draftContent.trim() !== "" ||
        effectiveTags.length > 0
      );
    }
    if (!selectedMemory) return false;
    return (
      normalizedDraftPath !== selectedMemory.key ||
      draftContent !== selectedMemory.content ||
      effectiveTags.join("\0") !== selectedMemory.tags.join("\0")
    );
  }, [
    selectedId,
    selectedMemory,
    normalizedDraftPath,
    draftContent,
    effectiveTags,
  ]);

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
        .then((raw) => {
          if (!active) return;
          const ws = [...raw].sort(compareMemoryPaths);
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
    if (!normalizedDraftPath) return false;
    return memories.some(
      (m) => m.key === normalizedDraftPath && m.id !== selectedId,
    );
  }, [memories, normalizedDraftPath, selectedId]);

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

  const isFiltering = Boolean(searchQuery.trim() || activeTag !== "all");

  const folderGroups = useMemo(() => {
    const byFolder = new Map<
      string,
      { meta: CanonicalFolderMeta; items: WorkspaceMemory[] }
    >();
    for (const cf of CANONICAL_FOLDERS) {
      byFolder.set(cf.id, { meta: cf, items: [] });
    }
    const customNames: string[] = [];
    const rootItems: WorkspaceMemory[] = [];

    for (const item of filteredItems) {
      const dir = topFolderOf(item.key);
      if (!dir) {
        rootItems.push(item);
      } else if (byFolder.has(dir)) {
        byFolder.get(dir)!.items.push(item);
      } else {
        if (!customNames.includes(dir)) {
          customNames.push(dir);
          byFolder.set(dir, {
            meta: {
              id: dir,
              label: `${dir}/`,
              dotClass: "bg-zinc-500",
              description: "Custom workspace memory folder",
              allowQuickClear: true,
            },
            items: [],
          });
        }
        byFolder.get(dir)!.items.push(item);
      }
    }

    const ordered = [
      ...CANONICAL_FOLDERS.map((cf) => byFolder.get(cf.id)!),
      ...customNames.sort((a, b) => a.localeCompare(b)).map((n) => byFolder.get(n)!),
    ].filter((g) => !isFiltering || g.items.length > 0);

    return { ordered, rootItems };
  }, [filteredItems, isFiltering]);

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
    const pathErr = validateMemoryPath(draftKey);
    const key = normalizeMemoryPath(draftKey);
    const content = draftContent.trim();
    if (pathErr) {
      setError(pathErr);
      return;
    }
    if (!content) {
      setError("Content is required.");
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
      if (selectedMemory && selectedMemory.key !== saved.key) {
        await deleteWorkspaceMemory(daemonPort, workspaceId, selectedMemory.id);
      }
      setTagInput("");
      setPendingAction(null);
      onStatusNotice?.(`Saved workspace memory "${saved.key}".`);

      const updated = (
        await listWorkspaceMemories(daemonPort, workspaceId)
      ).sort(compareMemoryPaths);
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

  const handleClearFolder = useCallback(
    async (folderId: string) => {
      if (!workspaceId) return;
      const targets = memories.filter((m) => topFolderOf(m.key) === folderId);
      if (targets.length === 0) {
        setConfirmClearFolder(null);
        return;
      }
      setClearing(true);
      setError(null);
      try {
        for (const item of targets) {
          await deleteWorkspaceMemory(daemonPort, workspaceId, item.id);
        }
        const removedIds = new Set(targets.map((t) => t.id));
        const remaining = memories.filter((m) => !removedIds.has(m.id));
        setMemories(remaining);
        onCountChange?.(remaining.length);
        setConfirmClearFolder(null);
        if (selectedId && removedIds.has(selectedId)) {
          setMobileDetailOpen(false);
          applySelectionToDraft(remaining[0]?.id ?? null, remaining);
        }
        onStatusNotice?.(
          `Cleared ${targets.length} file${targets.length === 1 ? "" : "s"} in ${folderId}/.`,
        );
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        setClearing(false);
      }
    },
    [
      workspaceId,
      memories,
      daemonPort,
      onCountChange,
      selectedId,
      applySelectionToDraft,
      onStatusNotice,
    ],
  );

  const handleClearAll = useCallback(async () => {
    if (!workspaceId) return;
    setClearing(true);
    setError(null);
    try {
      const res = await clearWorkspaceMemories(daemonPort, workspaceId);
      setMemories([]);
      onCountChange?.(0);
      setConfirmClear(false);
      setConfirmClearFolder(null);
      setMobileDetailOpen(false);
      applySelectionToDraft(null, []);
      onStatusNotice?.(
        `Cleared ${res.cleared} workspace memory file${res.cleared === 1 ? "" : "s"}${workspaceName ? ` for ${workspaceName}` : ""}.`,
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

  const handleStartNew = useCallback(
    (prefix = "plans/") => {
      attemptAction(() => {
        setCollapsedFolders((prev) => ({
          ...prev,
          [prefix.replace(/\/$/, "")]: false,
        }));
        applySelectionToDraft(NEW_NOTE_ID, memories, prefix);
        setMobileDetailOpen(true);
        window.setTimeout(() => {
          const inp = keyInputRef.current;
          if (inp) {
            inp.focus();
            inp.setSelectionRange(inp.value.length, inp.value.length);
          }
        }, 0);
      });
    },
    [attemptAction, applySelectionToDraft, memories],
  );

  const handleTriggerHandoff = useCallback(
    (kind: "build" | "design" | "plan", file: WorkspaceMemory) => {
      if (!onHandoff) return;
      attemptAction(() => {
        const stem = fileStemOf(file.key);
        const dir = topFolderOf(file.key);
        let mode: "plan" | "agent" = kind === "build" ? "agent" : "plan";
        let prompt = "";

        if (kind === "build") {
          const companionDir = dir === "plans" ? "designs" : "plans";
          const companion = memories.find(
            (m) =>
              topFolderOf(m.key) === companionDir &&
              fileStemOf(m.key) === stem,
          );
          prompt = companion
            ? `Read \`${file.key}\` and \`${companion.key}\`, implement and verify the changes, then delete those completed handoff files from workspace memory.`
            : `Read \`${file.key}\`, implement and verify the changes, then delete this completed handoff file from workspace memory.`;
        } else if (kind === "design") {
          mode = "plan";
          prompt = `Read \`${file.key}\`, iterate on interactive HTML mock-ups/design specs, and save the approved design under \`designs/\`.`;
        } else {
          mode = "plan";
          prompt = `Read \`${file.key}\`, inspect the codebase, and save a concrete file-level implementation plan under \`plans/\`.`;
        }

        onHandoff({ mode, prompt });
      });
    },
    [onHandoff, attemptAction, memories],
  );

  const handleRequestClose = useCallback(() => {
    if (confirmDelete) {
      setConfirmDelete(false);
      return;
    }
    if (confirmClear) {
      setConfirmClear(false);
      return;
    }
    if (confirmClearFolder) {
      setConfirmClearFolder(null);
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
    confirmClearFolder,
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
          normalizedDraftPath &&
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
          confirmClearFolder ||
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
    normalizedDraftPath,
    draftContent,
    isDirty,
    handleSave,
    confirmDelete,
    confirmClear,
    confirmClearFolder,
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
    draftContent.length === 0
      ? 0
      : Math.max(1, Math.ceil(draftContent.length / 4));
  const isModal = variant === "modal" || variant === "inline";

  const selectedFolder = selectedMemory ? topFolderOf(selectedMemory.key) : "";
  const showHandoffStrip =
    Boolean(onHandoff) &&
    Boolean(selectedMemory) &&
    selectedId !== NEW_NOTE_ID &&
    (selectedFolder === "plans" || selectedFolder === "designs");

  const previewExt = fileExtensionOf(normalizedDraftPath);
  const isHtmlPreview =
    previewExt === "html" || previewExt === "htm" || previewExt === "svg";
  const isMermaidPreview = previewExt === "mmd" || previewExt === "mermaid";

  const confirmFolderFileCount = useMemo(
    () =>
      confirmClearFolder
        ? memories.filter((m) => topFolderOf(m.key) === confirmClearFolder)
            .length
        : 0,
    [confirmClearFolder, memories],
  );

  // Breakpoint for master-detail split: md in modal/inline (wider container), lg in standalone view
  const showDetailOnMobile = mobileDetailOpen && Boolean(selectedId);
  const isCompactMemoryViewport = useMediaQuery(
    isModal ? "(max-width: 767px)" : "(max-width: 1023px)",
  );

  useAndroidBackHandler(
    Boolean(
      confirmDelete ||
        confirmClear ||
        confirmClearFolder ||
        pendingAction ||
        isDirty,
    ),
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

  const renderFileRow = (item: WorkspaceMemory, indented: boolean) => {
    const isSelected = selectedId === item.id;
    const showDirtyDot = isSelected && isDirty;
    const ext = fileExtensionOf(item.key);
    const typeTag =
      ext === "html" || ext === "htm"
        ? "HTML"
        : ext === "svg"
          ? "SVG"
          : ext === "mmd" || ext === "mermaid"
            ? "MMD"
            : null;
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
        className={`w-full text-left ${indented ? "pl-8 pr-3.5" : "px-3.5"} py-2 transition flex items-center justify-between gap-2 border-l-2 ${
          isSelected
            ? "bg-violet-500/15 border-l-violet-500"
            : "border-l-transparent hover:bg-zinc-900/60"
        }`}
      >
        <div className="min-w-0 flex items-center gap-1.5">
          {showDirtyDot && (
            <span
              className="h-1.5 w-1.5 rounded-full bg-amber-400 shrink-0"
              title="Unsaved changes"
            />
          )}
          <span
            className={`font-mono text-xs truncate ${
              isSelected
                ? "font-semibold text-violet-100"
                : "font-medium text-zinc-200"
            }`}
          >
            {indented ? relativePathInFolder(item.key) : item.key}
          </span>
          {typeTag && (
            <span className="px-1.5 py-0.5 rounded-md bg-amber-500/15 border border-amber-400/35 text-amber-200 text-[0.625rem] font-mono shrink-0">
              {typeTag}
            </span>
          )}
        </div>
        <span className="text-[0.6875rem] text-zinc-500 shrink-0">
          {formatRelativeTime(item.updated_at)}
        </span>
      </button>
    );
  };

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
            Select a registered project workspace in Orchestrate to view and
            edit shared workspace memory files.
          </p>
        </div>
      ) : (
        <div
          className={`grid grid-cols-1 ${
            isModal
              ? "md:grid-cols-12 flex-1 min-h-0"
              : "lg:grid-cols-12 min-h-[540px]"
          }`}
        >
          {/* LEFT RAIL: Virtual Filesystem Folder Tree */}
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
                    Search memory files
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
                    placeholder="Search paths, content, tags…"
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
                  onClick={() => handleStartNew("plans/")}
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

            {/* Scoped Folder Clear Confirmation Bar */}
            {confirmClearFolder && (
              <InlineConfirm
                variant="bar"
                className="border-t-0 border-b border-rose-500/30"
                prompt={`Clear ${confirmFolderFileCount} file${confirmFolderFileCount === 1 ? "" : "s"} in ${confirmClearFolder}/? (context/ stays intact)`}
                confirmLabel={`Clear ${confirmClearFolder}/`}
                busy={clearing}
                onConfirm={() => void handleClearFolder(confirmClearFolder)}
                onCancel={() => setConfirmClearFolder(null)}
              />
            )}

            {/* Scrollable Folder Tree */}
            <div
              className={`flex-1 overflow-y-auto py-1.5 space-y-1 ${
                isModal ? "min-h-0" : "max-h-[520px]"
              }`}
            >
              {loading ? (
                <div className="py-12 flex items-center justify-center gap-2 text-xs text-zinc-400">
                  <Loader2
                    className="h-4 w-4 animate-spin text-violet-400"
                    aria-hidden="true"
                  />
                  Loading memory files…
                </div>
              ) : (
                <>
                  {/* New Draft Row */}
                  {selectedId === NEW_NOTE_ID && (
                    <div className="px-3.5 py-2.5 bg-violet-500/15 border-l-2 border-l-violet-500 space-y-0.5">
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-mono text-xs font-semibold text-violet-200 truncate">
                          {normalizedDraftPath || "untitled.md"}
                        </span>
                        <span className="text-[0.625rem] font-medium uppercase tracking-wider text-violet-300 shrink-0">
                          New
                        </span>
                      </div>
                      <p className="text-[0.6875rem] text-zinc-400 truncate">
                        {draftContent.trim() ||
                          "Drafting new workspace memory file…"}
                      </p>
                    </div>
                  )}

                  {isFiltering &&
                  folderGroups.ordered.length === 0 &&
                  folderGroups.rootItems.length === 0 ? (
                    <div className="py-12 px-4 text-center space-y-1.5">
                      <p className="text-xs text-zinc-300 font-medium">
                        No memory files match your filter.
                      </p>
                      <p className="text-[0.6875rem] text-zinc-500 max-w-xs mx-auto">
                        Try clearing your search or tag filter.
                      </p>
                    </div>
                  ) : (
                    <>
                      {folderGroups.ordered.map(({ meta, items }) => {
                        const isCollapsed = Boolean(collapsedFolders[meta.id]);
                        return (
                          <div key={meta.id} className="select-none">
                            <div className="px-2.5 py-1 flex items-center justify-between gap-1.5 hover:bg-zinc-900/60 transition">
                              <button
                                type="button"
                                aria-expanded={!isCollapsed}
                                onClick={() =>
                                  setCollapsedFolders((prev) => ({
                                    ...prev,
                                    [meta.id]: !isCollapsed,
                                  }))
                                }
                                className="flex-1 min-w-0 flex items-center gap-1.5 py-0.5 text-left"
                              >
                                {isCollapsed ? (
                                  <ChevronRight
                                    className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                                    aria-hidden="true"
                                  />
                                ) : (
                                  <ChevronDown
                                    className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                                    aria-hidden="true"
                                  />
                                )}
                                <span
                                  className={`h-2 w-2 rounded-full shrink-0 ${meta.dotClass}`}
                                  aria-hidden="true"
                                />
                                <span className="font-mono text-xs font-semibold text-zinc-200 truncate">
                                  {meta.label}
                                </span>
                                <span className="font-mono text-[0.6875rem] text-zinc-500 shrink-0">
                                  {items.length}
                                </span>
                              </button>
                              <div className="flex items-center gap-1 shrink-0">
                                <button
                                  type="button"
                                  onClick={() => handleStartNew(`${meta.id}/`)}
                                  title={`New file in ${meta.label}`}
                                  aria-label={`New file in ${meta.label}`}
                                  className="touch-target h-6 w-6 rounded-md border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-100 inline-flex items-center justify-center transition"
                                >
                                  <Plus
                                    className="h-3 w-3"
                                    aria-hidden="true"
                                  />
                                </button>
                                {meta.allowQuickClear && items.length > 0 && (
                                  <button
                                    type="button"
                                    onClick={() => {
                                      setConfirmClear(false);
                                      setConfirmClearFolder(meta.id);
                                    }}
                                    title={`Clear ${meta.label}`}
                                    aria-label={`Clear all files in ${meta.label}`}
                                    className="touch-target h-6 w-6 rounded-md border border-transparent hover:border-rose-500/30 hover:bg-rose-500/10 text-zinc-500 hover:text-rose-300 inline-flex items-center justify-center transition"
                                  >
                                    <Trash2
                                      className="h-3 w-3"
                                      aria-hidden="true"
                                    />
                                  </button>
                                )}
                              </div>
                            </div>

                            {!isCollapsed && (
                              <div>
                                {items.length === 0 ? (
                                  <p className="pl-8 pr-3.5 py-1 text-[0.6875rem] text-zinc-500 italic">
                                    {meta.description}
                                  </p>
                                ) : (
                                  items.map((item) => renderFileRow(item, true))
                                )}
                              </div>
                            )}
                          </div>
                        );
                      })}

                      {/* Root-level legacy flat keys */}
                      {folderGroups.rootItems.length > 0 && (
                        <div className="pt-1.5 mt-1 border-t border-zinc-800/80">
                          <div className="px-3.5 py-1 text-[0.625rem] font-medium uppercase tracking-wider text-zinc-500">
                            Root (Unfiled)
                          </div>
                          {folderGroups.rootItems.map((item) =>
                            renderFileRow(item, false),
                          )}
                        </div>
                      )}
                    </>
                  )}
                </>
              )}
            </div>

            {/* List Footer */}
            {confirmClear ? (
              <InlineConfirm
                variant="bar"
                prompt={`Clear all ${totalCount} file${totalCount === 1 ? "" : "s"}${workspaceName ? ` for ${workspaceName}` : ""}?`}
                confirmLabel="Clear all"
                busy={clearing}
                onConfirm={() => void handleClearAll()}
                onCancel={() => setConfirmClear(false)}
              />
            ) : (
              <div className="px-3.5 py-2.5 border-t border-zinc-800/80 bg-zinc-950/40 flex items-center justify-between gap-2 text-[0.6875rem] text-zinc-400 shrink-0">
                <span className="truncate">
                  {totalCount} file{totalCount === 1 ? "" : "s"}
                  {workspaceName ? ` · ${workspaceName}` : ""}
                </span>
                {totalCount > 0 && (
                  <button
                    type="button"
                    onClick={() => {
                      setConfirmClearFolder(null);
                      setConfirmClear(true);
                    }}
                    className="inline-flex items-center gap-1 text-xs text-rose-300 hover:text-rose-200 transition shrink-0"
                  >
                    <Trash2 className="h-3 w-3" aria-hidden="true" />
                    Clear All
                  </button>
                )}
              </div>
            )}
          </div>

          {/* RIGHT PANE: Path Editor, Rich Preview & Session Handoff */}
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
                Back to files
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
                  You have unsaved changes to this file.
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

            {/* Single-File Delete Confirmation Banner */}
            {confirmDelete && selectedMemory && (
              <InlineConfirm
                variant="bar"
                className="border-t-0 border-b border-rose-500/30"
                prompt={`Delete workspace memory "${selectedMemory.key}"?`}
                confirmLabel="Delete file"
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
                    ? "Create your first workspace memory file"
                    : "Select a file to view or edit"}
                </p>
                <p className="text-[0.6875rem] text-zinc-500 max-w-xs">
                  Organize active handoffs in <span className="font-mono text-zinc-400">plans/</span> and{" "}
                  <span className="font-mono text-zinc-400">designs/</span>, audits in{" "}
                  <span className="font-mono text-zinc-400">reports/</span>, and durable repo facts in{" "}
                  <span className="font-mono text-zinc-400">context/</span>.
                </p>
                <button
                  type="button"
                  onClick={() => handleStartNew("plans/")}
                  className="mt-1 inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New Memory File
                </button>
              </div>
            ) : (
              <div className="flex-1 flex flex-col min-h-0">
                {/* Path, Handoff & Controls Header */}
                <div className="px-4 py-3 border-b border-zinc-800/80 space-y-2.5 shrink-0">
                  {/* Contextual Session Handoff Strip (plans/* and designs/* only) */}
                  {showHandoffStrip && selectedMemory && (
                    <div className="rounded-xl border border-zinc-800 bg-zinc-950/70 px-3 py-2 flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 min-w-0">
                        <span
                          className={`px-2 py-0.5 rounded-full border text-[0.6875rem] font-mono shrink-0 ${
                            selectedFolder === "plans"
                              ? "bg-violet-500/15 border-violet-400/35 text-violet-200"
                              : "bg-amber-500/15 border-amber-400/35 text-amber-200"
                          }`}
                        >
                          {selectedFolder === "plans"
                            ? "Active Plan"
                            : "Active Design"}
                        </span>
                        <span className="text-[0.6875rem] text-zinc-400 truncate">
                          Pre-fills a fresh thread composer
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5 shrink-0">
                        <button
                          type="button"
                          onClick={() =>
                            handleTriggerHandoff(
                              selectedFolder === "plans" ? "design" : "plan",
                              selectedMemory,
                            )
                          }
                          className="px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                        >
                          {selectedFolder === "plans" ? "Design" : "Plan"}
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            handleTriggerHandoff("build", selectedMemory)
                          }
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-emerald-400/35 bg-emerald-500/15 hover:bg-emerald-500/25 text-emerald-200 text-xs font-medium transition"
                        >
                          <span>Build in New Chat</span>
                          <ArrowRight
                            className="h-3 w-3"
                            aria-hidden="true"
                          />
                        </button>
                      </div>
                    </div>
                  )}

                  <div className="flex flex-wrap items-end justify-between gap-2">
                    <div className="flex-1 min-w-[180px]">
                      <div className="flex items-center justify-between gap-2 mb-1">
                        <label
                          htmlFor="memory-editor-key"
                          className="text-[0.6875rem] font-medium uppercase tracking-wider text-zinc-500"
                        >
                          Path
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
                        placeholder="e.g. plans/auth-refresh.md, context/conventions.md"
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
                          title="Delete file"
                          aria-label={`Delete ${selectedMemory.key}`}
                          className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-full border border-rose-500/30 bg-rose-500/10 hover:bg-rose-500/20 text-rose-300 text-xs font-medium transition"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          <span className="hidden sm:inline">Delete</span>
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Quick Folder Prefix Chips when creating a new file */}
                  {selectedId === NEW_NOTE_ID && (
                    <div className="flex flex-wrap items-center gap-1.5 text-[0.6875rem]">
                      <span className="text-zinc-500">Folder:</span>
                      {CANONICAL_FOLDERS.map((cf) => {
                        const prefix = `${cf.id}/`;
                        const active = topFolderOf(normalizedDraftPath) === cf.id ||
                          draftKey.trim().startsWith(prefix);
                        return (
                          <button
                            key={cf.id}
                            type="button"
                            onClick={() => {
                              const leaf = normalizedDraftPath
                                ? relativePathInFolder(normalizedDraftPath)
                                : "";
                              const nextPath =
                                leaf === cf.id ? prefix : `${prefix}${leaf}`;
                              setDraftKey(nextPath);
                              keyInputRef.current?.focus();
                            }}
                            className={`px-2 py-0.5 rounded-md border font-mono transition ${
                              active
                                ? "bg-violet-500/15 border-violet-400/35 text-violet-200"
                                : "bg-zinc-950 border-zinc-800 text-zinc-400 hover:text-zinc-200 hover:border-zinc-700"
                            }`}
                          >
                            {cf.label}
                          </button>
                        );
                      })}
                    </div>
                  )}

                  {/* Duplicate path warning */}
                  {duplicateKeyCollision && (
                    <div className="flex items-center gap-1.5 text-[0.6875rem] text-amber-300">
                      <AlertTriangle
                        className="h-3.5 w-3.5 shrink-0"
                        aria-hidden="true"
                      />
                      <span>
                        Another file already uses this path — saving will
                        overwrite it.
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
                            setDraftTags((prev) =>
                              prev.filter((t) => t !== tag),
                            )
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
                        draftTags.length === 0 ? "Add tag + Enter…" : "Add tag…"
                      }
                      className="flex-1 min-w-[96px] bg-transparent text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none"
                    />
                  </div>
                </div>

                {/* Content Area (Editor or Rich Preview by file extension) */}
                <div className="flex-1 p-4 flex flex-col min-h-[220px] overflow-hidden">
                  {editorMode === "edit" ? (
                    <>
                      <label
                        htmlFor="memory-editor-content"
                        className="sr-only"
                      >
                        Memory file content
                      </label>
                      <textarea
                        id="memory-editor-content"
                        value={draftContent}
                        onChange={(e) => setDraftContent(e.target.value)}
                        aria-describedby={
                          error ? "memory-workspace-error" : undefined
                        }
                        placeholder="Write concise Markdown plans, HTML mockups, audit reports, or durable repo context…"
                        className="flex-1 w-full min-h-[200px] p-3 rounded-xl border border-zinc-800 bg-zinc-950 font-mono text-xs leading-relaxed text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60 resize-none"
                      />
                    </>
                  ) : !draftContent.trim() ? (
                    <div className="flex-1 w-full min-h-[200px] p-3.5 rounded-xl border border-zinc-800 bg-zinc-950/60">
                      <p className="text-xs text-zinc-500 italic">
                        Nothing to preview yet.
                      </p>
                    </div>
                  ) : isHtmlPreview ? (
                    <div className="flex-1 w-full min-h-[200px] rounded-xl border border-zinc-800 bg-zinc-950/60 overflow-hidden flex flex-col">
                      <HtmlPreviewFrame
                        code={draftContent}
                        language={previewExt === "svg" ? "svg" : "html"}
                        fillHeight
                      />
                    </div>
                  ) : (
                    <div className="flex-1 w-full min-h-[200px] p-3.5 rounded-xl border border-zinc-800 bg-zinc-950/60 overflow-y-auto">
                      <MarkdownContent
                        content={
                          isMermaidPreview
                            ? `\`\`\`mermaid\n${draftContent}\n\`\`\``
                            : draftContent
                        }
                        compact
                      />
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
                      <span
                        className={isDirty ? "text-amber-300 font-medium" : ""}
                      >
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
                        !normalizedDraftPath ||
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
