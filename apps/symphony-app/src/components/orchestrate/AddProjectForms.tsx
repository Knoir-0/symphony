import type { FormEvent } from "react";
import { FolderOpen, Loader2, X } from "lucide-react";
import type { ProjectAddMode } from "../OrchestrateView";

export interface AddProjectFormsProps {
  canCreateProjects: boolean;
  projectAddMode: ProjectAddMode;
  manualFolderPath: string;
  isProjectBusy: boolean;
  onSetProjectAddMode: (mode: ProjectAddMode) => void;
  onSetManualFolderPath: (path: string) => void;
  onAddManualFolder: (e: FormEvent) => void;
}

export function AddProjectForms({
  canCreateProjects,
  projectAddMode,
  manualFolderPath,
  isProjectBusy,
  onSetProjectAddMode,
  onSetManualFolderPath,
  onAddManualFolder,
}: AddProjectFormsProps) {
  if (!canCreateProjects || projectAddMode !== "manual_folder") {
    return null;
  }

  return (
    <form
      onSubmit={onAddManualFolder}
      className="mb-2.5 rounded-xl border border-violet-500/30 bg-zinc-950/90 p-2.5 space-y-2"
    >
      <div className="flex items-center justify-between text-xs font-medium text-violet-300">
        <span>Add Folder Path</span>
        <button
          type="button"
          onClick={() => onSetProjectAddMode("none")}
          className="text-zinc-400 hover:text-zinc-200 p-0.5"
          aria-label="Close folder form"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </button>
      </div>
      <label htmlFor="manual-folder-path-input" className="sr-only">
        Folder path
      </label>
      <input
        id="manual-folder-path-input"
        type="text"
        required
        value={manualFolderPath}
        onChange={(e) => onSetManualFolderPath(e.target.value)}
        placeholder="/Users/you/projects/my-app"
        className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
      />
      <button
        type="submit"
        disabled={isProjectBusy || !manualFolderPath.trim()}
        className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
      >
        {isProjectBusy ? (
          <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
        ) : (
          <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
        )}
        Add Folder
      </button>
    </form>
  );
}
