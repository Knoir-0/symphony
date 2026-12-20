import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Brain,
  Check,
  Loader2,
  Pencil,
  Plus,
  Search,
  Trash2,
  X,
} from "lucide-react";
import {
  clearConversationMemories,
  clearWorkspaceMemories,
  deleteConversationMemory,
  deleteWorkspaceMemory,
  listConversationMemories,
  listWorkspaceMemories,
  upsertConversationMemory,
  upsertWorkspaceMemory,
} from "../../api";
import type { ConversationMemory, WorkspaceMemory } from "../../types";
import { InlineConfirm } from "../ui/InlineConfirm";
import { SegmentedControl } from "../ui/SegmentedControl";

export type MemoryScopeTab = "conversation" | "workspace";

interface MemoryManagerModalProps {
  open: boolean;
  initialScope?: MemoryScopeTab;
  daemonPort: number;
  goalId: string | null;
  workspaceId: string | null;
  workspaceName: string | null;
  onClose: () => void;
  onStatusNotice?: (message: string) => void;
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

export function MemoryManagerModal({
  open,
  initialScope = "conversation",
  daemonPort,
  goalId,
  workspaceId,
  workspaceName,
  onClose,
  onStatusNotice,
}: MemoryManagerModalProps) {
  const [scope, setScope] = useState<MemoryScopeTab>(initialScope);
  const [convMemories, setConvMemories] = useState<ConversationMemory[]>([]);
  const [wsMemories, setWsMemories] = useState<WorkspaceMemory[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");

  // Inline add / edit state
  const [editorOpen, setEditorOpen] = useState(false);
  const [editingOriginalKey, setEditingOriginalKey] = useState<string | null>(null);
  const [draftKey, setDraftKey] = useState("");
  const [draftContent, setDraftContent] = useState("");
  const [draftTags, setDraftTags] = useState("");
  const [saving, setSaving] = useState(false);

  // Per-item delete & clear-scope confirmation
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const [clearing, setClearing] = useState(false);

  useEffect(() => {
    if (!open) return;
    setScope(
      initialScope === "conversation" && !goalId && workspaceId
        ? "workspace"
        : initialScope,
    );
    setEditorOpen(false);
    setEditingOriginalKey(null);
    setConfirmClear(false);
    setFilter("");
    setError(null);
  }, [open, initialScope, goalId, workspaceId]);

  const loadMemories = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [conv, ws] = await Promise.all([
        goalId ? listConversationMemories(daemonPort, goalId) : Promise.resolve([]),
        workspaceId
          ? listWorkspaceMemories(daemonPort, workspaceId)
          : Promise.resolve([]),
      ]);
      setConvMemories(conv);
      setWsMemories(ws);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, [daemonPort, goalId, workspaceId]);

  useEffect(() => {
    if (open) {
      void loadMemories();
    }
  }, [open, loadMemories]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  const activeItems = useMemo(() => {
    const raw = scope === "conversation" ? convMemories : wsMemories;
    const q = filter.trim().toLowerCase();
    if (!q) return raw;
    return raw.filter(
      (m) =>
        m.key.toLowerCase().includes(q) ||
        m.content.toLowerCase().includes(q) ||
        m.tags.some((t) => t.toLowerCase().includes(q)),
    );
  }, [scope, convMemories, wsMemories, filter]);

  if (!open) return null;

  const scopeUnavailable =
    (scope === "conversation" && !goalId) ||
    (scope === "workspace" && !workspaceId);

  const openAddForm = () => {
    setEditingOriginalKey(null);
    setDraftKey("");
    setDraftContent("");
    setDraftTags("");
    setEditorOpen(true);
    setConfirmClear(false);
    setError(null);
  };

  const openEditForm = (item: ConversationMemory | WorkspaceMemory) => {
    setEditingOriginalKey(item.key);
    setDraftKey(item.key);
    setDraftContent(item.content);
    setDraftTags(item.tags.join(", "));
    setEditorOpen(true);
    setConfirmClear(false);
    setError(null);
  };

  const handleSave = async () => {
    const key = draftKey.trim();
    const content = draftContent.trim();
    if (!key || !content) {
      setError("Both key and content are required.");
      return;
    }
    const tags = draftTags
      .split(",")
      .map((t) => t.trim())
      .filter(Boolean);

    setSaving(true);
    setError(null);
    try {
      if (scope === "conversation") {
        if (!goalId) {
          setError("Start a chat session before saving conversation memory.");
          return;
        }
        const saved = await upsertConversationMemory(
          daemonPort,
          goalId,
          key,
          content,
          tags,
        );
        // If user renamed an existing key, delete the old entry
        if (editingOriginalKey && editingOriginalKey !== key) {
          const old = convMemories.find((m) => m.key === editingOriginalKey);
          if (old) {
            await deleteConversationMemory(daemonPort, goalId, old.id);
          }
        }
        onStatusNotice?.(`Saved conversation memory "${saved.key}".`);
      } else {
        if (!workspaceId) {
          setError("Select a project workspace before saving workspace memory.");
          return;
        }
        const saved = await upsertWorkspaceMemory(
          daemonPort,
          workspaceId,
          key,
          content,
          tags,
        );
        if (editingOriginalKey && editingOriginalKey !== key) {
          const old = wsMemories.find((m) => m.key === editingOriginalKey);
          if (old) {
            await deleteWorkspaceMemory(daemonPort, workspaceId, old.id);
          }
        }
        onStatusNotice?.(`Saved workspace memory "${saved.key}".`);
      }
      setEditorOpen(false);
      setEditingOriginalKey(null);
      await loadMemories();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (item: ConversationMemory | WorkspaceMemory) => {
    setDeletingId(item.id);
    setError(null);
    try {
      if (scope === "conversation" && goalId) {
        await deleteConversationMemory(daemonPort, goalId, item.id);
        setConvMemories((prev) => prev.filter((m) => m.id !== item.id));
        onStatusNotice?.(`Deleted conversation memory "${item.key}".`);
      } else if (scope === "workspace" && workspaceId) {
        await deleteWorkspaceMemory(daemonPort, workspaceId, item.id);
        setWsMemories((prev) => prev.filter((m) => m.id !== item.id));
        onStatusNotice?.(`Deleted workspace memory "${item.key}".`);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setDeletingId(null);
    }
  };

  const handleClearScope = async () => {
    setClearing(true);
    setError(null);
    try {
      if (scope === "conversation" && goalId) {
        const res = await clearConversationMemories(daemonPort, goalId);
        setConvMemories([]);
        onStatusNotice?.(
          `Cleared ${res.cleared} working memory note${res.cleared === 1 ? "" : "s"} for this chat.`,
        );
      } else if (scope === "workspace" && workspaceId) {
        const res = await clearWorkspaceMemories(daemonPort, workspaceId);
        setWsMemories([]);
        onStatusNotice?.(
          `Cleared ${res.cleared} workspace memory note${res.cleared === 1 ? "" : "s"}${workspaceName ? ` for ${workspaceName}` : ""}.`,
        );
      }
      setConfirmClear(false);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setClearing(false);
    }
  };

  const totalInScope =
    scope === "conversation" ? convMemories.length : wsMemories.length;

  return (
    <div
      className="fixed inset-0 z-50 flex items-end sm:items-center justify-center bg-zinc-950/70 backdrop-blur-xs sm:p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Memory Manager"
        className="w-full sm:max-w-2xl max-h-[85dvh] sm:max-h-[80dvh] flex flex-col rounded-t-2xl sm:rounded-2xl border border-zinc-800 bg-zinc-900 shadow-2xl overflow-hidden safe-bottom"
      >
        {/* Header */}
        <div className="px-4 py-3 border-b border-zinc-800 flex items-start justify-between gap-3">
          <div className="flex items-start gap-2.5 min-w-0">
            <div className="h-7 w-7 rounded-lg border border-violet-400/30 bg-violet-500/15 text-violet-300 flex items-center justify-center shrink-0 mt-0.5">
              <Brain className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="min-w-0">
              <h2 className="text-sm font-semibold text-zinc-100">Memory</h2>
              <p className="text-[0.6875rem] text-zinc-400">
                Notes injected into agent context at turn start and across compaction.
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close memory manager"
            className="h-7 w-7 rounded-lg border border-zinc-800 bg-zinc-950/60 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>

        {/* Toolbar: Scope Tabs + Filter + Add */}
        <div className="px-4 py-2.5 border-b border-zinc-800/80 bg-zinc-950/35 flex flex-col sm:flex-row sm:items-center justify-between gap-2">
          <SegmentedControl<MemoryScopeTab>
            size="sm"
            ariaLabel="Memory scope"
            value={scope}
            onChange={(next) => {
              setScope(next);
              setEditorOpen(false);
              setConfirmClear(false);
              setError(null);
            }}
            options={[
              {
                value: "conversation",
                label: "This Chat",
                badge: convMemories.length,
              },
              {
                value: "workspace",
                label: workspaceName ? workspaceName : "Workspace",
                badge: wsMemories.length,
              },
            ]}
          />

          <div className="flex items-center gap-2 min-w-0">
            <div className="relative flex-1 sm:w-44">
              <label htmlFor="memory-filter-input" className="sr-only">
                Filter memory keys
              </label>
              <Search className="h-3.5 w-3.5 text-zinc-500 absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" aria-hidden="true" />
              <input
                id="memory-filter-input"
                type="text"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder="Filter keys…"
                className="w-full pl-8 pr-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60"
              />
            </div>
            <button
              type="button"
              disabled={scopeUnavailable}
              onClick={openAddForm}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium shrink-0 transition"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              Add
            </button>
          </div>
        </div>

        {/* Error Banner */}
        {error && (
          <div
            id="memory-modal-error"
            role="alert"
            className="px-4 py-2 border-b border-rose-500/30 bg-rose-500/10 text-xs text-rose-200 flex items-center justify-between gap-2"
          >
            <span>{error}</span>
            <button
              type="button"
              onClick={() => setError(null)}
              className="text-rose-300 hover:text-rose-100"
              aria-label="Dismiss error"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        )}

        {/* Inline Add / Edit Form */}
        {editorOpen && (
          <div className="px-4 py-3 border-b border-zinc-800 bg-zinc-950/60 space-y-2">
            <div className="flex items-center justify-between">
              <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-violet-300">
                {editingOriginalKey ? "Edit Note" : "New Note"} ·{" "}
                {scope === "conversation" ? "This Chat" : "Workspace"}
              </span>
              <button
                type="button"
                onClick={() => {
                  setEditorOpen(false);
                  setEditingOriginalKey(null);
                }}
                className="text-zinc-400 hover:text-zinc-200 text-xs"
              >
                Cancel
              </button>
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
              <div className="min-w-0">
                <label htmlFor="memory-draft-key" className="sr-only">
                  Note key
                </label>
                <input
                  id="memory-draft-key"
                  type="text"
                  value={draftKey}
                  onChange={(e) => setDraftKey(e.target.value)}
                  aria-describedby={error ? "memory-modal-error" : undefined}
                  placeholder="Key (e.g. active-plan, test-setup)"
                  className="w-full px-2.5 py-1.5 rounded-lg border border-zinc-700 bg-zinc-950 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60"
                />
              </div>
              <div className="min-w-0">
                <label htmlFor="memory-draft-tags" className="sr-only">
                  Tags (optional, comma-separated)
                </label>
                <input
                  id="memory-draft-tags"
                  type="text"
                  value={draftTags}
                  onChange={(e) => setDraftTags(e.target.value)}
                  placeholder="Tags (optional, comma-separated)"
                  className="w-full px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-950 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60"
                />
              </div>
            </div>
            <div>
              <label htmlFor="memory-draft-content" className="sr-only">
                Note content
              </label>
              <textarea
                id="memory-draft-content"
                rows={3}
                value={draftContent}
                onChange={(e) => setDraftContent(e.target.value)}
                aria-describedby={error ? "memory-modal-error" : undefined}
                placeholder="Concise technical note or working context…"
                className="w-full px-2.5 py-1.5 rounded-lg border border-zinc-700 bg-zinc-950 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/60 resize-y"
              />
            </div>
            <div className="flex justify-end gap-1.5">
              <button
                type="button"
                disabled={saving}
                onClick={() => {
                  setEditorOpen(false);
                  setEditingOriginalKey(null);
                }}
                className="px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-300 text-xs transition"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={saving || !draftKey.trim() || !draftContent.trim()}
                onClick={() => void handleSave()}
                className="inline-flex items-center gap-1 px-3 py-1 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition"
              >
                {saving ? (
                  <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                ) : (
                  <Check className="h-3 w-3" aria-hidden="true" />
                )}
                Save
              </button>
            </div>
          </div>
        )}

        {/* List Body */}
        <div className="flex-1 overflow-y-auto p-4">
          {loading ? (
            <div className="py-10 flex items-center justify-center gap-2 text-xs text-zinc-400">
              <Loader2 className="h-4 w-4 animate-spin text-violet-400" aria-hidden="true" />
              Loading memories…
            </div>
          ) : scopeUnavailable ? (
            <div className="py-10 text-center text-xs text-zinc-400">
              {scope === "conversation"
                ? "Start or select a chat thread to manage working memory."
                : "Select a registered project workspace to manage workspace memory."}
            </div>
          ) : activeItems.length === 0 ? (
            <div className="py-10 text-center space-y-1.5">
              <p className="text-xs text-zinc-300 font-medium">
                {filter.trim()
                  ? "No memory notes match your filter."
                  : scope === "conversation"
                    ? "No working memory notes in this chat yet."
                    : "No saved workspace memory notes yet."}
              </p>
              <p className="text-[0.6875rem] text-zinc-500 max-w-sm mx-auto">
                {scope === "conversation"
                  ? "Working notes persist across turns and compaction in this chat, and are removed automatically when the chat is deleted."
                  : "Workspace notes persist across all chats and goals in this project."}
              </p>
            </div>
          ) : (
            <div className="rounded-xl border border-zinc-800 bg-zinc-950/45 divide-y divide-zinc-800/80 overflow-hidden">
              {activeItems.map((item) => (
                <div
                  key={item.id}
                  className="px-3.5 py-2.5 flex items-start justify-between gap-3 hover:bg-zinc-900/50 transition"
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-mono text-xs font-medium text-zinc-100 break-all">
                        {item.key}
                      </span>
                      {item.tags.map((tag) => (
                        <span
                          key={tag}
                          className="px-1.5 py-0.5 rounded bg-zinc-800 text-zinc-400 text-[0.625rem] font-mono"
                        >
                          {tag}
                        </span>
                      ))}
                      <span className="text-[0.6875rem] text-zinc-500">
                        {formatRelativeTime(item.updated_at)}
                      </span>
                    </div>
                    <p className="text-xs text-zinc-300 whitespace-pre-wrap break-words leading-relaxed">
                      {item.content}
                    </p>
                  </div>
                  <div className="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      onClick={() => openEditForm(item)}
                      title="Edit note"
                      aria-label={`Edit ${item.key}`}
                      className="h-7 w-7 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-zinc-700 text-zinc-400 hover:text-zinc-100 flex items-center justify-center transition"
                    >
                      <Pencil className="h-3 w-3" aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      disabled={deletingId === item.id}
                      onClick={() => void handleDelete(item)}
                      title="Delete note"
                      aria-label={`Delete ${item.key}`}
                      className="h-7 w-7 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-rose-500/40 hover:bg-rose-500/10 text-zinc-400 hover:text-rose-300 flex items-center justify-center transition"
                    >
                      {deletingId === item.id ? (
                        <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                      ) : (
                        <Trash2 className="h-3 w-3" aria-hidden="true" />
                      )}
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Footer */}
        {confirmClear ? (
          <InlineConfirm
            variant="bar"
            prompt={
              scope === "conversation"
                ? `Clear all ${totalInScope} working memory note${totalInScope === 1 ? "" : "s"} for this chat?`
                : `Clear all ${totalInScope} workspace memory note${totalInScope === 1 ? "" : "s"}${workspaceName ? ` for ${workspaceName}` : ""}?`
            }
            confirmLabel="Clear all"
            busy={clearing}
            onConfirm={() => void handleClearScope()}
            onCancel={() => setConfirmClear(false)}
          />
        ) : (
          <div className="px-4 py-2.5 border-t border-zinc-800 bg-zinc-950/35 flex flex-wrap items-center justify-between gap-2 text-[0.6875rem] text-zinc-400">
            <span>
              {totalInScope} note{totalInScope === 1 ? "" : "s"} ·{" "}
              {scope === "conversation"
                ? "auto-cleared when chat is deleted"
                : "shared across all chats in this workspace"}
            </span>
            {totalInScope > 0 && !scopeUnavailable && (
              <button
                type="button"
                onClick={() => setConfirmClear(true)}
                className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-rose-500/30 bg-rose-500/10 hover:bg-rose-500/20 text-rose-300 text-xs font-medium transition"
              >
                <Trash2 className="h-3 w-3" aria-hidden="true" />
                {scope === "conversation" ? "Clear This Chat" : "Clear Workspace"}
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
