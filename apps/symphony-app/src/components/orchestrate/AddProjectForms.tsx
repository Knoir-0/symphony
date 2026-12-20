import type { FormEvent } from "react";
import { FolderOpen, GitBranch, Loader2, X } from "lucide-react";
import type { ProjectAddMode } from "../OrchestrateView";

export interface AddProjectFormsProps {
  canCreateProjects: boolean;
  projectAddMode: ProjectAddMode;
  cloneRepoUrl: string;
  cloneDestDir: string;
  manualFolderPath: string;
  isProjectBusy: boolean;
  isTauri: boolean;
  onSetProjectAddMode: (mode: ProjectAddMode) => void;
  onSetCloneRepoUrl: (url: string) => void;
  onSetCloneDestDir: (dir: string) => void;
  onBrowseCloneDest: () => void;
  onCloneProjectRepo: (e: FormEvent) => void;
  onSetManualFolderPath: (path: string) => void;
  onAddManualFolder: (e: FormEvent) => void;
}

export function AddProjectForms({
  canCreateProjects,
  projectAddMode,
  cloneRepoUrl,
  cloneDestDir,
  manualFolderPath,
  isProjectBusy,
  isTauri,
  onSetProjectAddMode,
  onSetCloneRepoUrl,
  onSetCloneDestDir,
  onBrowseCloneDest,
  onCloneProjectRepo,
  onSetManualFolderPath,
  onAddManualFolder,
}: AddProjectFormsProps) {
  return (
    <>
      {canCreateProjects && projectAddMode === "clone" && (
        <form
          onSubmit={onCloneProjectRepo}
          className="mb-2.5 rounded-xl border border-violet-500/30 bg-zinc-950/90 p-2.5 space-y-2"
        >
          <div className="flex items-center justify-between text-xs font-medium text-violet-300">
            <span>Clone Repository</span>
            <button
              type="button"
              onClick={() => onSetProjectAddMode("none")}
              className="text-zinc-400 hover:text-zinc-200 p-0.5"
              aria-label="Close clone form"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
          <label htmlFor="clone-repo-url-input" className="sr-only">
            Repository URL
          </label>
          <input
            id="clone-repo-url-input"
            type="text"
            required
            value={cloneRepoUrl}
            onChange={(e) => onSetCloneRepoUrl(e.target.value)}
            placeholder="https://github.com/org/repo.git"
            className="w-full rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
          />
          <div className="flex items-center gap-1.5">
            <label htmlFor="clone-dest-dir-input" className="sr-only">
              Destination folder
            </label>
            <input
              id="clone-dest-dir-input"
              type="text"
              value={cloneDestDir}
              onChange={(e) => onSetCloneDestDir(e.target.value)}
              placeholder="Folder (default ~/SymphonyProjects)"
              className="flex-1 min-w-0 rounded-lg bg-zinc-900 border border-zinc-700 px-2.5 py-1.5 text-xs font-mono text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
            />
            {isTauri && (
              <button
                type="button"
                onClick={onBrowseCloneDest}
                className="p-1.5 rounded-lg bg-zinc-800 hover:bg-zinc-700 text-zinc-200 shrink-0"
                title="Choose destination parent folder"
                aria-label="Choose destination parent folder"
              >
                <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
          </div>
          <button
            type="submit"
            disabled={isProjectBusy || !cloneRepoUrl.trim()}
            className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {isProjectBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            ) : (
              <GitBranch className="h-3.5 w-3.5" aria-hidden="true" />
            )}
            {isProjectBusy ? "Cloning…" : "Clone & Add"}
          </button>
        </form>
      )}

      {canCreateProjects && projectAddMode === "manual_folder" && (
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
            className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-1.5 rounded-lg bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
          >
            {isProjectBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            ) : (
              <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
            )}
            Add Folder
          </button>
        </form>
      )}
    </>
  );
}
