import { useCallback, useState, type FormEvent } from "react";
import {
  cloneProjectRepository,
  isTauriRuntime,
  listWorkspaces,
  pickProjectFolder,
  recordErrorLog,
  registerWorkspace,
  removeWorkspace,
} from "../api";
import type {
  ChatSession,
  FleetOverviewSnapshot,
  FoundationStatus,
  RegisteredWorkspace,
} from "../types";
import type { ProjectAddMode } from "../components/OrchestrateView";

export interface UseWorkspacesControlParams {
  canCreateProjects: boolean;
  status: FoundationStatus;
  fleet: FleetOverviewSnapshot;
  sessions: ChatSession[];
  activeSession: ChatSession | null;
  setActiveGoalId: (goalId: string | null) => void;
  setBannerError: (err: string | null) => void;
  setBannerSuccess: (msg: string | null) => void;
  refreshAll: () => Promise<void>;
  refreshSessions: () => Promise<void>;
}

export function useWorkspacesControl({
  canCreateProjects,
  status,
  fleet,
  sessions,
  activeSession,
  setActiveGoalId,
  setBannerError,
  setBannerSuccess,
  refreshAll,
  refreshSessions,
}: UseWorkspacesControlParams) {
  const [projects, setProjects] = useState<RegisteredWorkspace[]>([]);
  const [expandedProjectIds, setExpandedProjectIds] = useState<
    Record<string, boolean>
  >({});
  const [activeProjectId, setActiveProjectId] = useState<string | null>(null);
  const [projectAddMode, setProjectAddMode] = useState<ProjectAddMode>("none");
  const [cloneRepoUrl, setCloneRepoUrl] = useState("");
  const [cloneDestDir, setCloneDestDir] = useState("");
  const [manualFolderPath, setManualFolderPath] = useState("");
  const [isProjectBusy, setIsProjectBusy] = useState(false);
  const [mobileProjectsOpen, setMobileProjectsOpen] = useState(false);

  const refreshProjects = useCallback(async () => {
    try {
      const list = await listWorkspaces();
      setProjects(list);
      if (list.length > 0) {
        setActiveProjectId((prev) =>
          prev && list.some((p) => p.id === prev) ? prev : list[0].id,
        );
        setExpandedProjectIds((prev) => {
          if (Object.keys(prev).length > 0) return prev;
          return { [list[0].id]: true };
        });
      } else {
        setActiveProjectId(null);
      }
    } catch (err) {
      console.error("Failed loading projects:", err);
      void recordErrorLog({
        level: "warn",
        source: "ui::workspaces",
        message: "Failed loading projects",
        details: String(err),
      });
    }
  }, []);

  function activateRegisteredWorkspace(ws: RegisteredWorkspace) {
    setProjects((prev) => {
      const filtered = prev.filter((p) => p.id !== ws.id);
      return [...filtered, ws];
    });
    setActiveProjectId(ws.id);
    setExpandedProjectIds((prev) => ({ ...prev, [ws.id]: true }));
    const matchingSession = sessions.find((s) => s.workspace_id === ws.id);
    if (activeSession?.workspace_id !== ws.id) {
      setActiveGoalId(matchingSession?.id ?? null);
    }
  }

  function toggleProjectExpanded(projectId: string) {
    setExpandedProjectIds((prev) => ({
      ...prev,
      [projectId]: !prev[projectId],
    }));
    setActiveProjectId(projectId);
  }

  async function handleSelectProjectFolder() {
    setBannerError(null);
    setBannerSuccess(null);
    if (!isTauriRuntime()) {
      if (!canCreateProjects) {
        setBannerError(
          "Selecting a folder on Android requires the native Android app.",
        );
        return;
      }
      setProjectAddMode("manual_folder");
      return;
    }
    setIsProjectBusy(true);
    try {
      const picked = await pickProjectFolder();
      if (!picked) {
        return;
      }
      const ws = await registerWorkspace(picked);
      activateRegisteredWorkspace(ws);
      setProjectAddMode("none");
      setBannerSuccess(
        `Added project "${ws.name}" and synced it across your connected network.`,
      );
      await refreshAll();
    } catch (err) {
      const msg = String(err);
      if (msg.includes("manually")) {
        setProjectAddMode("manual_folder");
      }
      setBannerError(msg);
    } finally {
      setIsProjectBusy(false);
    }
  }

  async function handleAddManualFolder(e: FormEvent) {
    e.preventDefault();
    if (!canCreateProjects || !manualFolderPath.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsProjectBusy(true);
    try {
      const ws = await registerWorkspace(manualFolderPath.trim());
      activateRegisteredWorkspace(ws);
      setManualFolderPath("");
      setProjectAddMode("none");
      setBannerSuccess(
        `Added project "${ws.name}" and synced it across your connected network.`,
      );
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsProjectBusy(false);
    }
  }

  async function handleBrowseCloneDest() {
    if (!isTauriRuntime()) return;
    try {
      const picked = await pickProjectFolder();
      if (picked) {
        setCloneDestDir(picked);
      }
    } catch (err) {
      setBannerError(String(err));
    }
  }

  async function handleCloneProjectRepo(e: FormEvent) {
    e.preventDefault();
    if (!canCreateProjects || !cloneRepoUrl.trim()) return;
    setBannerError(null);
    setBannerSuccess(null);
    setIsProjectBusy(true);
    try {
      const ws = await cloneProjectRepository(
        cloneRepoUrl.trim(),
        cloneDestDir.trim() || undefined,
      );
      activateRegisteredWorkspace(ws);
      setCloneRepoUrl("");
      setCloneDestDir("");
      setProjectAddMode("none");
      setBannerSuccess(
        `Cloned "${ws.name}" to ${ws.root_path} and synced it across your connected network.`,
      );
      await refreshAll();
    } catch (err) {
      setBannerError(String(err));
    } finally {
      setIsProjectBusy(false);
    }
  }

  async function handleRemoveProject(project: RegisteredWorkspace) {
    const isLocalOwner =
      !project.owner_node_id || project.owner_node_id === status.node_id;
    const isOrphanedRemote =
      !isLocalOwner &&
      !!project.owner_node_id &&
      !fleet.paired_peers.some((p) => p.node_id === project.owner_node_id);
    if (!canCreateProjects && !isOrphanedRemote) return;
    setBannerError(null);
    try {
      await removeWorkspace(project.id);
      const remaining = projects.filter((p) => p.id !== project.id);
      const nextProjectId =
        activeProjectId === project.id
          ? (remaining[0]?.id ?? null)
          : activeProjectId;
      setProjects(remaining);
      setExpandedProjectIds((prev) => {
        if (!(project.id in prev)) return prev;
        const next = { ...prev };
        delete next[project.id];
        return next;
      });
      if (activeProjectId === project.id) {
        setActiveProjectId(nextProjectId);
      }
      if (activeSession?.workspace_id === project.id) {
        const nextSession = nextProjectId
          ? (sessions.find((s) => s.workspace_id === nextProjectId) ?? null)
          : null;
        setActiveGoalId(nextSession?.id ?? null);
      }
      await Promise.all([refreshProjects(), refreshSessions(), refreshAll()]);
    } catch (err) {
      setBannerError(String(err));
    }
  }

  return {
    projects,
    setProjects,
    expandedProjectIds,
    setExpandedProjectIds,
    activeProjectId,
    setActiveProjectId,
    projectAddMode,
    setProjectAddMode,
    cloneRepoUrl,
    setCloneRepoUrl,
    cloneDestDir,
    setCloneDestDir,
    manualFolderPath,
    setManualFolderPath,
    isProjectBusy,
    mobileProjectsOpen,
    setMobileProjectsOpen,
    refreshProjects,
    toggleProjectExpanded,
    handleSelectProjectFolder,
    handleAddManualFolder,
    handleBrowseCloneDest,
    handleCloneProjectRepo,
    handleRemoveProject,
  };
}
