import { useRef } from "react";
import { Brain, X } from "lucide-react";
import {
  MemoryWorkspace,
  type MemoryWorkspaceHandle,
} from "../memory/MemoryWorkspace";

interface MemoryManagerModalProps {
  open: boolean;
  daemonPort: number;
  workspaceId: string | null;
  workspaceName: string | null;
  onClose: () => void;
  onStatusNotice?: (message: string) => void;
}

export function MemoryManagerModal({
  open,
  daemonPort,
  workspaceId,
  workspaceName,
  onClose,
  onStatusNotice,
}: MemoryManagerModalProps) {
  const workspaceRef = useRef<MemoryWorkspaceHandle | null>(null);

  if (!open) return null;

  const handleAttemptClose = () => {
    if (workspaceRef.current) {
      workspaceRef.current.requestClose();
    } else {
      onClose();
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-end md:items-center justify-center bg-zinc-950/70 backdrop-blur-xs md:p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) handleAttemptClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Memory Manager"
        className="w-full md:max-w-4xl h-[88dvh] md:h-[78dvh] flex flex-col rounded-t-2xl md:rounded-2xl border border-zinc-800 bg-zinc-900 shadow-2xl overflow-hidden safe-bottom"
      >
        {/* Header */}
        <div className="px-4 py-3 border-b border-zinc-800 flex items-start justify-between gap-3 shrink-0">
          <div className="flex items-start gap-2.5 min-w-0">
            <div className="h-7 w-7 rounded-lg border border-violet-400/30 bg-violet-500/15 text-violet-300 flex items-center justify-center shrink-0 mt-0.5">
              <Brain className="h-4 w-4" aria-hidden="true" />
            </div>
            <div className="min-w-0">
              <h2 className="text-sm font-semibold text-zinc-100 truncate">
                Memory{workspaceName ? ` · ${workspaceName}` : ""}
              </h2>
              <p className="text-[0.6875rem] text-zinc-400">
                Shared workspace notes injected into agent context.
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={handleAttemptClose}
            aria-label="Close memory manager"
            className="h-7 w-7 rounded-lg border border-zinc-800 bg-zinc-950/60 hover:bg-zinc-800 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>

        {/* Shared Master-Detail Workspace */}
        <MemoryWorkspace
          ref={workspaceRef}
          daemonPort={daemonPort}
          workspaceId={workspaceId}
          workspaceName={workspaceName}
          variant="modal"
          onStatusNotice={onStatusNotice}
          onRequestClose={onClose}
        />
      </div>
    </div>
  );
}
