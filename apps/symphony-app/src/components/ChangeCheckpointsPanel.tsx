import { useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  GitBranch,
  Loader2,
  RotateCcw,
  X,
} from "lucide-react";
import { getCheckpointFileDiff, undoChangeCheckpoint } from "../api";
import type {
  ChangeCheckpoint,
  UndoCheckpointScope,
  UndoConflictEntry,
} from "../types";
import { DiffCodeBlock } from "./markdown/DiffCodeBlock";
import { useToast } from "./ui/Toast";

interface ChangeCheckpointsPanelProps {
  daemonPort: number;
  checkpoints: ChangeCheckpoint[];
  /** Scope used for the top-level "Undo Turn" / "Undo Run" action. */
  groupUndoScope: UndoCheckpointScope;
  groupUndoLabel: string;
  /** `"orchestrate"` renders a quiet collapsed-by-default inline pill; `"automate"` renders an inset accordion body. */
  variant: "orchestrate" | "automate";
  /** Controlled expanded state for `"automate"` variant (ignored when `"orchestrate"`). */
  expanded?: boolean;
  onToggleExpanded?: () => void;
  /** Called after any successful undo so the parent can refresh checkpoint data. */
  onChanged: () => Promise<void> | void;
}

interface ActiveDiffState {
  checkpointId: string;
  filePath: string;
  commitSha: string;
  diff: string;
}

export function ChangeCheckpointsPanel({
  daemonPort,
  checkpoints,
  groupUndoScope,
  groupUndoLabel,
  variant,
  expanded: controlledExpanded,
  onToggleExpanded,
  onChanged,
}: ChangeCheckpointsPanelProps) {
  const toast = useToast();
  const [localExpanded, setLocalExpanded] = useState(false);
  const [openCpId, setOpenCpId] = useState<string | null>(null);
  const [confirmKey, setConfirmKey] = useState<string | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [conflicts, setConflicts] = useState<{
    targetLabel: string;
    entries: UndoConflictEntry[];
  } | null>(null);
  const [activeDiff, setActiveDiff] = useState<ActiveDiffState | null>(null);
  const [loadingDiffKey, setLoadingDiffKey] = useState<string | null>(null);

  if (checkpoints.length === 0) {
    return null;
  }

  const isExpanded =
    variant === "automate"
      ? (controlledExpanded ?? localExpanded)
      : localExpanded;
  const toggleExpanded = () => {
    if (variant === "automate" && onToggleExpanded) {
      onToggleExpanded();
    } else {
      setLocalExpanded((prev) => !prev);
    }
  };

  const allReverted = checkpoints.every((c) => c.status === "reverted");
  const totalFiles = checkpoints.reduce((sum, c) => sum + c.files.length, 0);
  const totalAdditions = checkpoints.reduce(
    (sum, c) => sum + c.files.reduce((a, f) => a + f.additions, 0),
    0,
  );
  const totalDeletions = checkpoints.reduce(
    (sum, c) => sum + c.files.reduce((d, f) => d + f.deletions, 0),
    0,
  );
  const branchName =
    checkpoints[0]?.branch_name && checkpoints[0].branch_name !== "internal"
      ? checkpoints[0].branch_name
      : null;

  const runUndo = async (
    key: string,
    targetLabel: string,
    scope: UndoCheckpointScope,
  ) => {
    setConfirmKey(null);
    setBusyKey(key);
    try {
      const res = await undoChangeCheckpoint(daemonPort, scope);
      if (res.reverted) {
        setConflicts(null);
        const shortSha = res.revert_commit_sha?.slice(0, 7);
        toast.success(
          shortSha
            ? `Reverted ${targetLabel} (${shortSha})`
            : `Reverted ${targetLabel}`,
        );
        await onChanged();
      } else {
        setConflicts({
          targetLabel,
          entries: res.conflicts,
        });
        if (variant === "orchestrate") {
          setLocalExpanded(true);
        }
      }
    } catch (err) {
      toast.error(
        `Failed to undo ${targetLabel}: ${err instanceof Error ? err.message : String(err)}`,
      );
    } finally {
      setBusyKey(null);
    }
  };

  const openFileDiff = async (cp: ChangeCheckpoint, filePath: string) => {
    const key = `${cp.id}:${filePath}`;
    if (
      activeDiff &&
      activeDiff.checkpointId === cp.id &&
      activeDiff.filePath === filePath
    ) {
      setActiveDiff(null);
      return;
    }
    setLoadingDiffKey(key);
    try {
      const res = await getCheckpointFileDiff(daemonPort, cp.id, filePath);
      setActiveDiff({
        checkpointId: cp.id,
        filePath: res.file_path,
        commitSha: res.commit_sha,
        diff: res.diff,
      });
    } catch (err) {
      toast.error(
        `Could not load diff: ${err instanceof Error ? err.message : String(err)}`,
      );
    } finally {
      setLoadingDiffKey(null);
    }
  };

  const renderConfirmUndo = (
    key: string,
    label: string,
    targetLabel: string,
    scope: UndoCheckpointScope,
    subtle = true,
  ) => {
    const isBusy = busyKey === key;
    if (isBusy) {
      return (
        <span className="inline-flex items-center gap-1 px-2 py-1 text-[0.6875rem] text-zinc-400">
          <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
          Undoing…
        </span>
      );
    }
    if (confirmKey === key) {
      return (
        <span className="inline-flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => void runUndo(key, targetLabel, scope)}
            className="px-2.5 py-1 rounded-full border border-rose-500/35 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-[0.6875rem] font-medium transition"
          >
            Confirm Undo
          </button>
          <button
            type="button"
            onClick={() => setConfirmKey(null)}
            className="px-2 py-1 rounded-full text-[0.6875rem] text-zinc-400 hover:text-zinc-200 transition"
          >
            Cancel
          </button>
        </span>
      );
    }
    return (
      <button
        type="button"
        disabled={busyKey !== null}
        onClick={() => setConfirmKey(key)}
        className={
          subtle
            ? "inline-flex items-center gap-1 px-2 py-1 rounded-full text-[0.6875rem] text-zinc-400 hover:text-rose-300 hover:bg-zinc-800/70 disabled:opacity-50 transition"
            : "inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:border-rose-500/40 hover:text-rose-200 text-zinc-300 text-[0.6875rem] font-medium disabled:opacity-50 transition"
        }
      >
        <RotateCcw className="h-3 w-3" aria-hidden="true" />
        {label}
      </button>
    );
  };

  const renderConflictBanner = () => {
    if (!conflicts) return null;
    return (
      <div className="rounded-xl border border-amber-500/35 bg-amber-500/10 p-3 space-y-2 text-xs">
        <div className="flex items-start justify-between gap-2">
          <div className="space-y-0.5 min-w-0">
            <div className="flex items-center gap-1.5 font-semibold text-amber-200">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              <span>Cannot cleanly undo — later change edited overlapping lines</span>
            </div>
            <p className="text-[0.6875rem] text-amber-200/85 leading-relaxed">
              Undoing “{conflicts.targetLabel}” was blocked so later edits are not clobbered. No files were modified.
            </p>
          </div>
          <button
            type="button"
            onClick={() => setConflicts(null)}
            aria-label="Dismiss conflict notice"
            className="p-1 rounded-lg text-amber-200/80 hover:text-amber-100 hover:bg-amber-500/15 transition shrink-0"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
        {conflicts.entries.length > 0 && (
          <div className="rounded-lg border border-zinc-800 bg-zinc-950/85 divide-y divide-zinc-800/80">
            {conflicts.entries.map((entry, idx) => (
              <div
                key={`${entry.file_path}-${entry.conflicting_commit_sha}-${idx}`}
                className="px-3 py-2 flex flex-wrap items-center justify-between gap-2"
              >
                <div className="space-y-0.5 min-w-0">
                  <div className="font-mono text-[0.6875rem] text-zinc-200 truncate">
                    {entry.file_path}
                  </div>
                  <div className="text-[0.6875rem] text-zinc-400">
                    Modified later by{" "}
                    <span className="text-zinc-200 font-medium">
                      {entry.conflicting_agent_label || "Commit"}
                    </span>{" "}
                    <span className="font-mono text-zinc-500">
                      {entry.conflicting_commit_sha.slice(0, 7)}
                    </span>
                  </div>
                </div>
                {entry.conflicting_checkpoint_id && (
                  <button
                    type="button"
                    disabled={busyKey !== null}
                    onClick={() =>
                      void runUndo(
                        `conflict-${entry.conflicting_checkpoint_id}`,
                        entry.conflicting_agent_label ||
                          entry.conflicting_commit_sha.slice(0, 7),
                        {
                          kind: "checkpoint",
                          checkpoint_id: entry.conflicting_checkpoint_id!,
                        },
                      )
                    }
                    className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-zinc-700 bg-zinc-900 hover:border-violet-500/50 text-zinc-200 text-[0.6875rem] font-medium transition shrink-0"
                  >
                    <RotateCcw className="h-3 w-3" aria-hidden="true" />
                    Undo later change first
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    );
  };

  const renderAccordionBody = () => (
    <div className="space-y-2">
      {renderConflictBanner()}

      <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/75 divide-y divide-zinc-800/80 overflow-hidden">
        {checkpoints.map((cp) => {
          const cpOpen = openCpId === cp.id;
          const cpReverted = cp.status === "reverted";
          const cpAdd = cp.files.reduce((s, f) => s + f.additions, 0);
          const cpDel = cp.files.reduce((s, f) => s + f.deletions, 0);
          const isSubagent = cp.agent_role === "subagent";

          return (
            <div key={cp.id} className={cpReverted ? "opacity-60" : ""}>
              <div className="px-3 py-2 flex flex-wrap items-center justify-between gap-2 hover:bg-zinc-900/50 transition">
                <button
                  type="button"
                  onClick={() => setOpenCpId(cpOpen ? null : cp.id)}
                  className="flex items-center gap-2 min-w-0 text-left flex-1"
                >
                  {cpOpen ? (
                    <ChevronDown
                      className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                      aria-hidden="true"
                    />
                  ) : (
                    <ChevronRight
                      className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                      aria-hidden="true"
                    />
                  )}
                  <span
                    className={`px-1.5 py-0.5 rounded-md border text-[0.6875rem] font-medium shrink-0 ${
                      isSubagent
                        ? "border-violet-400/35 bg-violet-500/15 text-violet-200"
                        : "border-zinc-800 bg-zinc-900 text-zinc-300"
                    }`}
                  >
                    {cp.agent_label}
                  </span>
                  <span
                    className={`text-xs truncate ${
                      cpReverted
                        ? "line-through text-zinc-500"
                        : "text-zinc-200"
                    }`}
                    title={cp.summary}
                  >
                    {cp.summary}
                  </span>
                </button>

                <div className="flex items-center gap-2 shrink-0 text-[0.6875rem]">
                  <span className="font-mono text-zinc-500">
                    {cp.commit_sha.slice(0, 7)}
                  </span>
                  <span className="font-mono text-emerald-400">+{cpAdd}</span>
                  <span className="font-mono text-rose-400">-{cpDel}</span>
                  {cpReverted ? (
                    <span className="text-zinc-500">Reverted</span>
                  ) : (
                    renderConfirmUndo(
                      `cp-${cp.id}`,
                      "Undo",
                      cp.agent_label,
                      { kind: "checkpoint", checkpoint_id: cp.id },
                      true,
                    )
                  )}
                </div>
              </div>

              {cpOpen && (
                <div className="border-t border-zinc-800/80 divide-y divide-zinc-800/60 bg-zinc-950/90 pl-5">
                  {cp.files.map((file) => {
                    const fileKey = `${cp.id}:${file.file_path}`;
                    const fileReverted = file.status === "reverted";
                    const isDiffOpen =
                      activeDiff?.checkpointId === cp.id &&
                      activeDiff.filePath === file.file_path;
                    const isDiffLoading = loadingDiffKey === fileKey;

                    return (
                      <div key={file.file_path} className="px-3 py-1.5 space-y-2">
                        <div className="flex flex-wrap items-center justify-between gap-2 text-[0.6875rem]">
                          <button
                            type="button"
                            onClick={() => void openFileDiff(cp, file.file_path)}
                            className={`font-mono text-left truncate flex-1 min-w-0 hover:text-violet-300 transition ${
                              fileReverted
                                ? "line-through text-zinc-500"
                                : "text-zinc-300"
                            }`}
                            title={file.file_path}
                          >
                            {file.file_path}
                          </button>

                          <div className="flex items-center gap-2 shrink-0">
                            <span className="font-mono text-emerald-400">
                              +{file.additions}
                            </span>
                            <span className="font-mono text-rose-400">
                              -{file.deletions}
                            </span>
                            <button
                              type="button"
                              onClick={() =>
                                void openFileDiff(cp, file.file_path)
                              }
                              className="text-zinc-400 hover:text-zinc-100 transition"
                            >
                              {isDiffLoading
                                ? "Loading…"
                                : isDiffOpen
                                  ? "Hide Diff"
                                  : "Diff"}
                            </button>
                            {fileReverted ? (
                              <span className="text-zinc-500">Reverted</span>
                            ) : (
                              renderConfirmUndo(
                                `file-${fileKey}`,
                                "Undo File",
                                file.file_path,
                                {
                                  kind: "file",
                                  checkpoint_id: cp.id,
                                  file_path: file.file_path,
                                },
                                true,
                              )
                            )}
                          </div>
                        </div>

                        {isDiffOpen && activeDiff && (
                          <div className="pb-1">
                            <DiffCodeBlock
                              code={activeDiff.diff || "(empty diff)"}
                              language="diff"
                              filePath={activeDiff.filePath}
                            />
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );

  if (variant === "automate") {
    if (!isExpanded) return null;
    return (
      <div className="space-y-2 pt-1">
        <div className="flex items-center justify-between gap-2 text-[0.6875rem] text-zinc-500 px-0.5">
          <span className="inline-flex items-center gap-1.5 font-mono truncate">
            <GitBranch
              className="h-3 w-3 text-violet-400 shrink-0"
              aria-hidden="true"
            />
            {branchName ?? "Isolated internal checkpoints"}
          </span>
          {!allReverted &&
            renderConfirmUndo(
              `group-${JSON.stringify(groupUndoScope)}`,
              groupUndoLabel,
              groupUndoLabel,
              groupUndoScope,
              false,
            )}
        </div>
        {renderAccordionBody()}
      </div>
    );
  }

  // Orchestrate variant: quiet collapsed-by-default inline pill (matching ToolCallsPanel)
  if (!isExpanded) {
    return (
      <div className="pt-0.5">
        <div className="inline-flex flex-wrap items-center gap-1.5 rounded-xl border border-zinc-800/90 bg-zinc-900/55 pl-2.5 pr-1.5 py-1 text-[0.6875rem]">
          <button
            type="button"
            onClick={toggleExpanded}
            className="inline-flex items-center gap-1.5 text-left text-zinc-300 hover:text-zinc-100 transition"
          >
            <ChevronRight
              className="h-3.5 w-3.5 text-zinc-500 shrink-0"
              aria-hidden="true"
            />
            <span
              className={`font-medium ${
                allReverted ? "line-through text-zinc-500" : "text-zinc-200"
              }`}
            >
              {allReverted
                ? "Changes reverted"
                : `${checkpoints.length} agent checkpoint${checkpoints.length > 1 ? "s" : ""} · ${totalFiles} file${totalFiles > 1 ? "s" : ""}`}
            </span>
            <span className="font-mono text-emerald-400">+{totalAdditions}</span>
            <span className="font-mono text-rose-400">-{totalDeletions}</span>
          </button>

          {!allReverted && (
            <>
              <span className="text-zinc-700">|</span>
              {renderConfirmUndo(
                `group-${JSON.stringify(groupUndoScope)}`,
                groupUndoLabel,
                groupUndoLabel,
                groupUndoScope,
                true,
              )}
            </>
          )}
        </div>
      </div>
    );
  }

  // Orchestrate expanded accordion drawer
  return (
    <div className="pt-0.5 space-y-2">
      <div className="rounded-xl border border-zinc-800/90 bg-zinc-900/55 overflow-hidden">
        <div className="px-3 py-2 flex flex-wrap items-center justify-between gap-2 border-b border-zinc-800/80 bg-zinc-900/70 text-[0.6875rem]">
          <button
            type="button"
            onClick={toggleExpanded}
            className="inline-flex items-center gap-1.5 font-medium text-zinc-200 hover:text-zinc-50 transition"
          >
            <ChevronDown
              className="h-3.5 w-3.5 text-zinc-400 shrink-0"
              aria-hidden="true"
            />
            <span>
              {checkpoints.length} agent checkpoint
              {checkpoints.length > 1 ? "s" : ""} · {totalFiles} file
              {totalFiles > 1 ? "s" : ""}
            </span>
            <span className="font-mono text-emerald-400">+{totalAdditions}</span>
            <span className="font-mono text-rose-400">-{totalDeletions}</span>
            {branchName && (
              <span className="hidden sm:inline font-mono text-zinc-500 ml-1">
                · {branchName}
              </span>
            )}
          </button>

          {!allReverted ? (
            renderConfirmUndo(
              `group-${JSON.stringify(groupUndoScope)}`,
              groupUndoLabel,
              groupUndoLabel,
              groupUndoScope,
              true,
            )
          ) : (
            <span className="text-zinc-500">Reverted</span>
          )}
        </div>

        <div className="p-2.5">{renderAccordionBody()}</div>
      </div>
    </div>
  );
}
