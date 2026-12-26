import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  ArrowLeft,
  ChevronDown,
  ChevronFirst,
  ChevronLast,
  ChevronRight,
  ChevronUp,
  Pencil,
  Plus,
  RotateCcw,
  Shield,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import {
  deletePermissionRule,
  getTrustProfile,
  listPermissionRules,
  onPermissionsUpdated,
  setTrustProfile,
  upsertPermissionRule,
} from "../api";
import type {
  PermissionDecision,
  PermissionRule,
  PermissionRuleInput,
  RegisteredWorkspace,
  TrustProfile,
  TrustProfileState,
} from "../types";
import { formatPermissionMatcher } from "./orchestrate/ApprovalQueueCard";
import {
  DECISION_BADGE_STYLES,
  InlineRuleEditor,
} from "./permissions/InlineRuleEditor";
import {
  PermissionsRailPanel,
  type PermissionsRailFilter,
} from "./permissions/PermissionsRailPanel";
import { StatusDot, StatusPill } from "./ui/Badge";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { useToast } from "./ui/Toast";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";

type DecisionFilter = "all" | PermissionDecision;
type InlineRuleEditorState =
  | null
  | { mode: "create" }
  | { mode: "edit"; ruleId: string };

const PERMISSIONS_RAIL_WIDTH_KEY = "symphony.permissionsRailWidth";
const PERMISSIONS_RAIL_OPEN_KEY = "symphony.permissionsRailOpen";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

interface TrustProfileOption {
  id: TrustProfile;
  name: string;
  tag: string;
  tagline: string;
  matrix: { domain: string; decision: PermissionDecision }[];
}

const TRUST_PROFILE_OPTIONS: TrustProfileOption[] = [
  {
    id: "strict",
    name: "Strict",
    tag: "Default",
    tagline:
      "Ask before deletes, web, MCP, remote git, and non-build shell commands.",
    matrix: [
      { domain: "File read / write / edit", decision: "allow" },
      { domain: "File delete / move", decision: "ask" },
      { domain: "Local git (commit)", decision: "allow" },
      { domain: "Remote git (push / PR)", decision: "ask" },
      { domain: "Build & test shell", decision: "allow" },
      {
        domain: "Dev shell (mkdir, cp, git add/stash, install)",
        decision: "ask",
      },
      { domain: "Web search", decision: "ask" },
      { domain: "Web fetch & MCP tools", decision: "ask" },
    ],
  },
  {
    id: "standard_dev",
    name: "Standard Dev",
    tag: "Low friction",
    tagline:
      "Auto-allows workspace refactoring, web search, and common local dev commands.",
    matrix: [
      { domain: "File read / write / edit", decision: "allow" },
      { domain: "File delete / move", decision: "allow" },
      { domain: "Local git (commit)", decision: "allow" },
      { domain: "Remote git (push / PR)", decision: "ask" },
      { domain: "Build & test shell", decision: "allow" },
      {
        domain: "Dev shell (mkdir, cp, git add/stash, install)",
        decision: "allow",
      },
      { domain: "Web search", decision: "allow" },
      { domain: "Web fetch & MCP tools", decision: "ask" },
    ],
  },
  {
    id: "trusted",
    name: "Trusted",
    tag: "High autonomy",
    tagline:
      "Auto-allows workspace files, local shell, web, and MCP. Still asks before git push/PR.",
    matrix: [
      { domain: "File read / write / edit", decision: "allow" },
      { domain: "File delete / move", decision: "allow" },
      { domain: "Local git (commit)", decision: "allow" },
      { domain: "Remote git (push / PR)", decision: "ask" },
      { domain: "Build & test shell", decision: "allow" },
      {
        domain: "Dev shell (mkdir, cp, git add/stash, install)",
        decision: "allow",
      },
      { domain: "Web search", decision: "allow" },
      { domain: "Web fetch & MCP tools", decision: "allow" },
    ],
  },
];

function getTrustProfileOption(profile: TrustProfile): TrustProfileOption {
  return (
    TRUST_PROFILE_OPTIONS.find((p) => p.id === profile) ??
    TRUST_PROFILE_OPTIONS[0]
  );
}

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
    const raw = window.localStorage.getItem(PERMISSIONS_RAIL_WIDTH_KEY);
    if (raw === null) return RAIL_DEFAULT_WIDTH;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return RAIL_DEFAULT_WIDTH;
    return clampRailWidth(parsed);
  } catch {
    return RAIL_DEFAULT_WIDTH;
  }
}

function readStoredRailOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(PERMISSIONS_RAIL_OPEN_KEY);
    if (raw === null) return true;
    return raw !== "false";
  } catch {
    return true;
  }
}

export interface PermissionsViewProps {
  workspaces: RegisteredWorkspace[];
  activeWorkspaceId: string | null;
  localNodeId?: string | null;
  isDeviceComputing?: boolean;
  isServingRemoteCompute?: boolean;
  hasMobileNavActivity?: boolean;
  onOpenMobileNav?: () => void;
  onSetSection?: (section: "orchestrate" | "mesh") => void;
  onRuleCountChange?: (count: number) => void;
}

export function PermissionsView({
  workspaces,
  activeWorkspaceId,
  localNodeId = null,
  isDeviceComputing = false,
  isServingRemoteCompute = false,
  hasMobileNavActivity = false,
  onOpenMobileNav,
  onSetSection,
  onRuleCountChange,
}: PermissionsViewProps) {
  const toast = useToast();

  // Split-studio rail state (mirrors AutomateView)
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const [railOpen, setRailOpen] = useState<boolean>(() => readStoredRailOpen());
  const [railWidth, setRailWidth] = useState<number>(() =>
    readStoredRailWidth(),
  );
  const [isResizingRail, setIsResizingRail] = useState(false);
  const railDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
  } | null>(null);
  const [mobileDetailOpen, setMobileDetailOpen] = useState(false);
  const isMobileStudioViewport = useMediaQuery("(max-width: 1023px)");

  useAndroidBackHandler(
    isMobileStudioViewport && mobileDetailOpen,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  // Selected scope: "global" or a workspace ID
  const [selectedScopeId, setSelectedScopeId] = useState<string>(() =>
    activeWorkspaceId && workspaces.some((w) => w.id === activeWorkspaceId)
      ? activeWorkspaceId
      : "global",
  );

  // Loaded data across Global + all registered workspaces
  const [loading, setLoading] = useState(true);
  const [globalProfile, setGlobalProfile] = useState<TrustProfile>("strict");
  const [workspaceProfiles, setWorkspaceProfiles] = useState<
    Record<string, TrustProfile | null>
  >({});
  const [globalRules, setGlobalRules] = useState<PermissionRule[]>([]);
  const [workspaceRulesMap, setWorkspaceRulesMap] = useState<
    Record<string, PermissionRule[]>
  >({});

  // UI filters & toggles
  const [railSearch, setRailSearch] = useState("");
  const [railFilter, setRailFilter] = useState<PermissionsRailFilter>("all");
  const [decisionFilter, setDecisionFilter] = useState<DecisionFilter>("all");
  const [showProfileMatrix, setShowProfileMatrix] = useState(false);
  const [showInheritedGlobal, setShowInheritedGlobal] = useState(true);
  const [savingProfile, setSavingProfile] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  // Inline Rule Editor state (replaces slide-over drawer)
  const rulesCardRef = useRef<HTMLDivElement | null>(null);
  const [ruleEditor, setRuleEditor] = useState<InlineRuleEditorState>(null);
  const [savingRule, setSavingRule] = useState(false);

  // Keep selectedScopeId valid if workspaces list changes
  useEffect(() => {
    if (
      selectedScopeId !== "global" &&
      !workspaces.some((w) => w.id === selectedScopeId)
    ) {
      setSelectedScopeId("global");
    }
  }, [selectedScopeId, workspaces]);

  // Persist rail open/width
  useEffect(() => {
    try {
      window.localStorage.setItem(PERMISSIONS_RAIL_OPEN_KEY, String(railOpen));
    } catch {
      // ignore storage errors
    }
  }, [railOpen]);

  const persistRailWidth = useCallback((w: number) => {
    try {
      window.localStorage.setItem(PERMISSIONS_RAIL_WIDTH_KEY, String(w));
    } catch {
      // ignore storage errors
    }
  }, []);

  const handleRailResizePointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      railDragRef.current = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startWidth: railWidth,
      };
      setIsResizingRail(true);
    },
    [railWidth],
  );

  const handleRailResizePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      const containerW = splitContainerRef.current?.clientWidth;
      const next = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(next);
    },
    [],
  );

  const finishRailResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = railDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const containerW = splitContainerRef.current?.clientWidth;
      const finalW = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(finalW);
      persistRailWidth(finalW);
      railDragRef.current = null;
      setIsResizingRail(false);
    },
    [persistRailWidth],
  );

  const handleRailResizeDoubleClick = useCallback(() => {
    const containerW = splitContainerRef.current?.clientWidth;
    const resetW = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
    setRailWidth(resetW);
    persistRailWidth(resetW);
  }, [persistRailWidth]);

  const handleRailResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      const containerW = splitContainerRef.current?.clientWidth;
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

  const workspaceIdsKey = useMemo(
    () =>
      workspaces
        .map((ws) => ws.id)
        .sort()
        .join("\0"),
    [workspaces],
  );
  const workspaceIds = useMemo(
    () => (workspaceIdsKey ? workspaceIdsKey.split("\0") : []),
    [workspaceIdsKey],
  );
  const hasLoadedRef = useRef(false);
  const refreshSeqRef = useRef(0);

  // Fetch global + all workspace rules & trust profiles
  const refreshAll = useCallback(async () => {
    const seq = ++refreshSeqRef.current;
    if (!hasLoadedRef.current) {
      setLoading(true);
    }
    try {
      const [gRules, gTrust, wsResults] = await Promise.all([
        listPermissionRules(null),
        getTrustProfile(null),
        Promise.all(
          workspaceIds.map(async (workspaceId) => {
            const [rules, tp] = await Promise.all([
              listPermissionRules(workspaceId),
              getTrustProfile(workspaceId),
            ]);
            return {
              workspaceId,
              localRules: rules.filter(
                (r) =>
                  r.scope === "workspace" && r.workspace_id === workspaceId,
              ),
              trust: tp,
            };
          }),
        ),
      ]);

      if (seq !== refreshSeqRef.current) return;

      const nextProfiles: Record<string, TrustProfile | null> = {};
      const nextRulesMap: Record<string, PermissionRule[]> = {};
      let totalCount = gRules.length;

      for (const entry of wsResults) {
        nextProfiles[entry.workspaceId] = entry.trust.workspace_profile ?? null;
        nextRulesMap[entry.workspaceId] = entry.localRules;
        totalCount += entry.localRules.length;
      }

      setGlobalRules(gRules);
      setGlobalProfile(gTrust.global_profile);
      setWorkspaceProfiles(nextProfiles);
      setWorkspaceRulesMap(nextRulesMap);
      onRuleCountChange?.(totalCount);
      hasLoadedRef.current = true;
    } catch (e) {
      if (seq !== refreshSeqRef.current) return;
      toast.error(`Failed to load permissions: ${String(e)}`);
    } finally {
      if (seq === refreshSeqRef.current) {
        setLoading(false);
      }
    }
  }, [workspaceIds, onRuleCountChange, toast]);

  useEffect(() => {
    void refreshAll();
  }, [refreshAll]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void onPermissionsUpdated(() => {
      if (!cancelled) {
        void refreshAll();
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refreshAll]);

  // Derived scope values
  const isGlobalSelected = selectedScopeId === "global";
  const selectedWorkspace = useMemo(
    () =>
      isGlobalSelected
        ? null
        : (workspaces.find((w) => w.id === selectedScopeId) ?? null),
    [isGlobalSelected, selectedScopeId, workspaces],
  );

  const isRemoteWorkspaceReadOnly = useMemo(() => {
    if (isGlobalSelected || !selectedWorkspace) return false;
    if (!selectedWorkspace.owner_node_id || !localNodeId) return false;
    return selectedWorkspace.owner_node_id !== localNodeId;
  }, [isGlobalSelected, selectedWorkspace, localNodeId]);

  const remoteWorkspaceOwnerName =
    selectedWorkspace?.owner_display_name?.trim() || "its host device";

  const editableWorkspaces = useMemo(
    () =>
      workspaces.filter(
        (ws) =>
          !ws.owner_node_id || !localNodeId || ws.owner_node_id === localNodeId,
      ),
    [workspaces, localNodeId],
  );

  const selectedWorkspaceCustomProfile: TrustProfile | null = selectedWorkspace
    ? (workspaceProfiles[selectedWorkspace.id] ?? null)
    : null;

  const isInheritingGlobal =
    !isGlobalSelected &&
    Boolean(selectedWorkspace) &&
    selectedWorkspaceCustomProfile === null;

  const effectiveProfile: TrustProfile = isGlobalSelected
    ? globalProfile
    : (selectedWorkspaceCustomProfile ?? globalProfile);

  const effectiveProfileOption = getTrustProfileOption(effectiveProfile);

  const currentScopeRules = useMemo(() => {
    if (isGlobalSelected) return globalRules;
    if (!selectedWorkspace) return [];
    return workspaceRulesMap[selectedWorkspace.id] ?? [];
  }, [isGlobalSelected, globalRules, selectedWorkspace, workspaceRulesMap]);

  const filteredScopeRules = useMemo(() => {
    if (decisionFilter === "all") return currentScopeRules;
    return currentScopeRules.filter((r) => r.decision === decisionFilter);
  }, [currentScopeRules, decisionFilter]);

  const totalRulesCount = useMemo(() => {
    let total = globalRules.length;
    for (const list of Object.values(workspaceRulesMap)) {
      total += list.length;
    }
    return total;
  }, [globalRules, workspaceRulesMap]);

  const inheritingWorkspaceCount = useMemo(
    () =>
      workspaces.filter(
        (w) =>
          workspaceProfiles[w.id] === null ||
          workspaceProfiles[w.id] === undefined,
      ).length,
    [workspaces, workspaceProfiles],
  );

  // Handlers
  const handleSelectScope = (scopeId: string, openMobile = false) => {
    setSelectedScopeId(scopeId);
    setConfirmDeleteId(null);
    setRuleEditor(null);
    if (openMobile) {
      setMobileDetailOpen(true);
    }
  };

  const openCreateRuleInline = (targetScopeId?: string) => {
    const requestedScope = targetScopeId ?? selectedScopeId;
    const requestedWs =
      requestedScope !== "global"
        ? workspaces.find((w) => w.id === requestedScope)
        : null;
    const requestedIsRemote = Boolean(
      requestedWs?.owner_node_id &&
        localNodeId &&
        requestedWs.owner_node_id !== localNodeId,
    );
    const resolvedScope = requestedIsRemote ? "global" : requestedScope;
    if (resolvedScope !== selectedScopeId) {
      setSelectedScopeId(resolvedScope);
    }
    setConfirmDeleteId(null);
    setRuleEditor({ mode: "create" });
    setMobileDetailOpen(true);
    requestAnimationFrame(() => {
      rulesCardRef.current?.scrollIntoView({
        behavior: "smooth",
        block: "nearest",
      });
    });
  };

  const openEditRuleInline = (rule: PermissionRule) => {
    if (isRemoteWorkspaceReadOnly) return;
    setConfirmDeleteId(null);
    setRuleEditor({ mode: "edit", ruleId: rule.id });
  };

  const handleSelectProfile = async (next: TrustProfile) => {
    if (isRemoteWorkspaceReadOnly) return;
    const targetWs = isGlobalSelected ? null : (selectedWorkspace?.id ?? null);
    setSavingProfile(true);
    try {
      const updated: TrustProfileState = await setTrustProfile(targetWs, next);
      if (targetWs) {
        setWorkspaceProfiles((prev) => ({
          ...prev,
          [targetWs]: updated.workspace_profile ?? null,
        }));
        toast.success(
          `${selectedWorkspace?.name ?? "Workspace"} trust profile set to ${getTrustProfileOption(next).name}`,
        );
      } else {
        setGlobalProfile(updated.global_profile);
        toast.success(
          `Global trust profile set to ${getTrustProfileOption(next).name}`,
        );
      }
    } catch (e) {
      toast.error(`Failed to update trust profile: ${String(e)}`);
    } finally {
      setSavingProfile(false);
    }
  };

  const handleResetWorkspaceProfile = async () => {
    if (!selectedWorkspace) return;
    setSavingProfile(true);
    try {
      const updated = await setTrustProfile(selectedWorkspace.id, null);
      setWorkspaceProfiles((prev) => ({
        ...prev,
        [selectedWorkspace.id]: updated.workspace_profile ?? null,
      }));
      toast.info(
        `${selectedWorkspace.name} now inherits Global (${getTrustProfileOption(updated.global_profile).name})`,
      );
    } catch (e) {
      toast.error(`Failed to reset workspace profile: ${String(e)}`);
    } finally {
      setSavingProfile(false);
    }
  };

  const handleSaveRule = async (input: PermissionRuleInput) => {
    setSavingRule(true);
    try {
      const isEdit = Boolean(input.id);
      await upsertPermissionRule(input);
      setRuleEditor(null);
      setSelectedScopeId(
        input.scope === "workspace" && input.workspace_id
          ? input.workspace_id
          : "global",
      );
      await refreshAll();
      toast.success(
        `${isEdit ? "Updated" : "Saved"} rule: ${formatPermissionMatcher(input.matcher)}`,
      );
    } catch (e) {
      toast.error(`Failed to save rule: ${String(e)}`);
    } finally {
      setSavingRule(false);
    }
  };

  const handleDeleteRule = async (ruleId: string) => {
    try {
      await deletePermissionRule(ruleId);
      setConfirmDeleteId(null);
      if (ruleEditor?.mode === "edit" && ruleEditor.ruleId === ruleId) {
        setRuleEditor(null);
      }
      await refreshAll();
      toast.info("Permission rule removed");
    } catch (e) {
      toast.error(`Failed to delete rule: ${String(e)}`);
    }
  };

  const renderComputePill = () => {
    if (!isDeviceComputing) return null;
    return (
      <button
        type="button"
        onClick={() =>
          onSetSection?.(isServingRemoteCompute ? "mesh" : "orchestrate")
        }
        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
          isServingRemoteCompute
            ? "border-violet-400/40 bg-violet-500/20 text-violet-200"
            : "border-emerald-400/40 bg-emerald-500/20 text-emerald-200"
        }`}
      >
        <StatusDot
          tone={isServingRemoteCompute ? "violet" : "emerald"}
          pulse
        />
        {isServingRemoteCompute ? "Serving" : "Computing"}
      </button>
    );
  };

  const renderScopeRail = (variant: "desktop" | "mobile") => (
    <PermissionsRailPanel
      variant={variant}
      workspaces={workspaces}
      selectedScopeId={selectedScopeId}
      isCreatingRule={ruleEditor?.mode === "create"}
      loading={loading}
      globalProfile={globalProfile}
      globalRules={globalRules}
      workspaceProfiles={workspaceProfiles}
      workspaceRulesMap={workspaceRulesMap}
      railSearch={railSearch}
      railFilter={railFilter}
      totalRulesCount={totalRulesCount}
      getProfileName={(profile) => getTrustProfileOption(profile).name}
      onSetRailSearch={setRailSearch}
      onSetRailFilter={setRailFilter}
      onSelectScope={handleSelectScope}
      onCreateRule={(scopeId) => openCreateRuleInline(scopeId)}
      onRefresh={() => void refreshAll()}
    />
  );

  return (
    <section className="flex-1 flex flex-col min-h-0">
      <div
        ref={splitContainerRef}
        className={`flex-1 flex min-h-0 overflow-hidden bg-zinc-950 ${
          isResizingRail ? "select-none cursor-col-resize" : ""
        }`}
      >
        {/* Desktop Resizable Scope Rail */}
        {railOpen && (
          <>
            <aside
              style={{ width: `${railWidth}px` }}
              className="hidden lg:flex shrink-0 bg-zinc-900/35 flex-col min-w-0 min-h-0"
            >
              {renderScopeRail("desktop")}
            </aside>
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize permissions scope panel"
              aria-valuemin={RAIL_MIN_WIDTH}
              aria-valuemax={RAIL_MAX_WIDTH}
              aria-valuenow={railWidth}
              tabIndex={0}
              title="Drag to resize · Double-click to reset"
              onPointerDown={handleRailResizePointerDown}
              onPointerMove={handleRailResizePointerMove}
              onPointerUp={finishRailResize}
              onPointerCancel={finishRailResize}
              onDoubleClick={handleRailResizeDoubleClick}
              onKeyDown={handleRailResizeKeyDown}
              className="hidden lg:flex relative w-px shrink-0 bg-zinc-800/80 cursor-col-resize group focus:outline-none z-10"
            >
              <span
                aria-hidden="true"
                className="absolute inset-y-0 -left-1 -right-1"
              />
              <span
                aria-hidden="true"
                className={`pointer-events-none absolute inset-y-0 left-1/2 -translate-x-1/2 transition-all duration-150 ${
                  isResizingRail
                    ? "w-0.5 bg-violet-500"
                    : "w-px bg-transparent group-hover:w-0.5 group-hover:bg-violet-500/70 group-focus-visible:w-0.5 group-focus-visible:bg-violet-500"
                }`}
              />
            </div>
          </>
        )}

        {/* Mobile / Tablet Page 1: Full-Screen Scope List */}
        {!mobileDetailOpen && (
          <div className="lg:hidden flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
            <header className="safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
              <div className="flex items-center gap-2.5 min-w-0 flex-1">
                <button
                  type="button"
                  onClick={() => onOpenMobileNav?.()}
                  aria-label="Back to menu"
                  className="md:hidden relative h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
                >
                  <ArrowLeft className="h-5 w-5" aria-hidden="true" />
                  {hasMobileNavActivity && (
                    <span className="absolute top-2 right-2 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
                  )}
                </button>
                <div className="min-w-0 flex-1">
                  <div className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                    Permissions
                  </div>
                  <div className="text-[0.6875rem] font-mono tabular-nums text-zinc-400 truncate leading-tight mt-0.5">
                    Global · {workspaces.length}{" "}
                    {workspaces.length === 1 ? "workspace" : "workspaces"}
                  </div>
                </div>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {renderComputePill()}
              </div>
            </header>

            {renderScopeRail("mobile")}
          </div>
        )}

        {/* Main Detail Column (Desktop always; Mobile Page 2 when mobileDetailOpen) */}
        <div
          className={`${
            mobileDetailOpen ? "flex" : "hidden lg:flex"
          } flex-1 flex-col min-w-0 min-h-0 bg-zinc-950 ${
            isResizingRail ? "pointer-events-none" : ""
          }`}
        >
          {/* Mobile / Tablet Page 2: Sticky Detail Header */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <button
              type="button"
              onClick={() => setMobileDetailOpen(false)}
              aria-label="Back to scopes"
              className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
            >
              <ArrowLeft className="h-5 w-5" aria-hidden="true" />
            </button>

            <div className="flex-1 min-w-0 px-0.5">
              <div className="flex items-center gap-1.5 min-w-0">
                <span className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                  {isGlobalSelected
                    ? "Global Defaults"
                    : (selectedWorkspace?.name ?? "Workspace")}
                </span>
                <StatusDot
                  tone={
                    isGlobalSelected || !isInheritingGlobal
                      ? "violet"
                      : "neutral"
                  }
                />
              </div>
              <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                {isGlobalSelected
                  ? `${getTrustProfileOption(globalProfile).name} · ${globalRules.length} ${globalRules.length === 1 ? "rule" : "rules"}`
                  : isInheritingGlobal
                    ? `Inheriting Global (${getTrustProfileOption(globalProfile).name})`
                    : `${getTrustProfileOption(effectiveProfile).name} · ${currentScopeRules.length} local`}
              </div>
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
              {renderComputePill()}
            </div>
          </header>

          {/* Desktop Quiet Single-Line Header */}
          <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0 flex-1">
              <button
                type="button"
                onClick={() => setRailOpen((prev) => !prev)}
                title={railOpen ? "Hide scopes rail" : "Show scopes rail"}
                aria-label={railOpen ? "Hide scopes rail" : "Show scopes rail"}
                className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
              >
                {railOpen ? (
                  <ChevronFirst className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronLast className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>

              <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                <ShieldCheck
                  className="h-3.5 w-3.5 text-violet-400"
                  aria-hidden="true"
                />
                <span>Permissions</span>
              </span>
              <span className="text-zinc-600 text-xs shrink-0">/</span>

              <h1 className="text-sm font-semibold text-zinc-100 truncate">
                {isGlobalSelected
                  ? "Global Defaults"
                  : (selectedWorkspace?.name ?? "Workspace")}
              </h1>

              {!isGlobalSelected && selectedWorkspace?.root_path && (
                <span className="hidden xl:inline-flex items-center rounded-md border border-zinc-800 bg-zinc-900/80 px-2 py-0.5 font-mono text-[0.6875rem] text-zinc-400 truncate max-w-[260px]">
                  {selectedWorkspace.root_path}
                </span>
              )}
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {isGlobalSelected ? (
                <StatusPill tone="violet" dotColor="bg-violet-400">
                  System Baseline
                </StatusPill>
              ) : isInheritingGlobal ? (
                <StatusPill tone="neutral">
                  Inheriting Global ({getTrustProfileOption(globalProfile).name}
                  )
                </StatusPill>
              ) : (
                <StatusPill tone="violet" dotColor="bg-violet-400">
                  Workspace Override
                </StatusPill>
              )}
            </div>
          </header>

          {/* Scrollable Detail Content */}
          <div className="flex-1 overflow-y-auto px-4 sm:px-6 py-5 safe-bottom">
            <div className="max-w-3xl mx-auto space-y-5">
              {/* Scope Impact Summary Strip */}
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/35 px-3.5 py-2.5 flex flex-wrap items-center justify-between gap-2 text-xs">
                {isGlobalSelected ? (
                  <>
                    <span className="text-zinc-300">
                      Changes here cascade to{" "}
                      <strong className="text-zinc-100 font-semibold">
                        {inheritingWorkspaceCount}{" "}
                        {inheritingWorkspaceCount === 1
                          ? "inheriting workspace"
                          : "inheriting workspaces"}
                      </strong>{" "}
                      and all unassigned chats &amp; automations.
                    </span>
                    <span className="font-mono text-[0.6875rem] text-zinc-400">
                      {globalRules.length} global{" "}
                      {globalRules.length === 1 ? "rule" : "rules"} active
                      everywhere
                    </span>
                  </>
                ) : (
                  <>
                    <span className="text-zinc-300">
                      {isRemoteWorkspaceReadOnly ? (
                        <>
                          Read-only mirror synced from{" "}
                          <strong className="text-zinc-100 font-semibold">
                            {remoteWorkspaceOwnerName}
                          </strong>
                          . Edit on that device to update workspace rules or
                          trust profile.
                        </>
                      ) : (
                        <>
                          Applies to{" "}
                          <strong className="text-zinc-100 font-semibold">
                            {selectedWorkspace?.name}
                          </strong>{" "}
                          across Orchestrate chats and scheduled Automations.
                        </>
                      )}
                    </span>
                    <span className="font-mono text-[0.6875rem] text-zinc-400">
                      {currentScopeRules.length} local + {globalRules.length}{" "}
                      inherited global
                    </span>
                  </>
                )}
              </div>

              {/* Card 1: Trust Profile */}
              <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden divide-y divide-zinc-800/80">
                <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2">
                  <div className="space-y-0.5 min-w-0">
                    <div className="flex items-center gap-2">
                      <ShieldCheck
                        className="h-4 w-4 text-violet-300 shrink-0"
                        aria-hidden="true"
                      />
                      <h2 className="text-xs font-semibold text-zinc-100">
                        Trust Profile
                      </h2>
                    </div>
                    <p className="text-[0.6875rem] text-zinc-400">
                      Baseline permissions for Agent &amp; Autonomous runs ·
                      Plan mode stays read-only
                    </p>
                  </div>
                  <span className="text-[0.6875rem] text-zinc-400">
                    {isGlobalSelected
                      ? "Applies by default to all workspaces"
                      : isInheritingGlobal
                        ? `Inheriting Global (${getTrustProfileOption(globalProfile).name})`
                        : `Overriding Global (${getTrustProfileOption(globalProfile).name})`}
                  </span>
                </div>

                <div className="p-4 space-y-3">
                  <div
                    className="grid grid-cols-1 sm:grid-cols-3 gap-2.5"
                    role="radiogroup"
                    aria-label="Trust profile"
                  >
                    {TRUST_PROFILE_OPTIONS.map((opt) => {
                      const selected = opt.id === effectiveProfile;
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          role="radio"
                          aria-checked={selected}
                          disabled={savingProfile || isRemoteWorkspaceReadOnly}
                          onClick={() => void handleSelectProfile(opt.id)}
                          className={`text-left rounded-xl border p-3.5 transition-colors space-y-2 disabled:opacity-60 ${
                            selected
                              ? "border-violet-500/50 bg-violet-500/10"
                              : "border-zinc-800 bg-zinc-950/70 hover:border-zinc-700"
                          }`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex items-center gap-1.5 flex-wrap">
                              <span className="text-xs font-semibold text-zinc-100">
                                {opt.name}
                              </span>
                              <span className="inline-flex items-center rounded-md border border-zinc-800 bg-zinc-900 px-1.5 py-0.5 text-[0.625rem] text-zinc-400">
                                {opt.tag}
                              </span>
                            </div>
                            <span
                              className={`h-3.5 w-3.5 rounded-full border flex items-center justify-center shrink-0 ${
                                selected
                                  ? "border-violet-400"
                                  : "border-zinc-600"
                              }`}
                            >
                              {selected && (
                                <span className="h-2 w-2 rounded-full bg-violet-400" />
                              )}
                            </span>
                          </div>
                          <p className="text-[0.6875rem] text-zinc-400 leading-relaxed">
                            {opt.tagline}
                          </p>
                        </button>
                      );
                    })}
                  </div>

                  {/* Collapsible Effective Defaults Matrix */}
                  <div className="rounded-xl border border-zinc-800/90 bg-zinc-950/60 overflow-hidden">
                    <button
                      type="button"
                      onClick={() => setShowProfileMatrix((prev) => !prev)}
                      className="w-full px-3 py-2 flex items-center justify-between gap-2 text-xs text-zinc-300 hover:bg-zinc-900/60 transition-colors"
                    >
                      <span className="flex items-center gap-1.5">
                        <span className="text-zinc-400">
                          Effective defaults for
                        </span>
                        <span className="font-semibold text-zinc-100">
                          {effectiveProfileOption.name}
                        </span>
                      </span>
                      <span className="inline-flex items-center gap-1 text-[0.6875rem] text-zinc-500">
                        {showProfileMatrix ? (
                          <>
                            Hide <ChevronUp className="h-3.5 w-3.5" />
                          </>
                        ) : (
                          <>
                            Inspect <ChevronDown className="h-3.5 w-3.5" />
                          </>
                        )}
                      </span>
                    </button>

                    {showProfileMatrix && (
                      <div className="p-3 pt-2 border-t border-zinc-800/80 space-y-2.5">
                        <div className="grid grid-cols-1 sm:grid-cols-2 gap-1.5">
                          {effectiveProfileOption.matrix.map((row) => (
                            <div
                              key={row.domain}
                              className="flex items-center justify-between gap-2 rounded-lg border border-zinc-800/80 bg-zinc-900/60 px-2.5 py-1.5"
                            >
                              <span className="text-[0.6875rem] text-zinc-300">
                                {row.domain}
                              </span>
                              <span
                                className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[0.625rem] font-mono font-semibold uppercase tracking-wide shrink-0 ${DECISION_BADGE_STYLES[row.decision]}`}
                              >
                                {row.decision}
                              </span>
                            </div>
                          ))}
                        </div>

                        <div className="flex flex-wrap items-center justify-between gap-2 pt-1 border-t border-zinc-800/60 text-[0.6875rem]">
                          <p className="text-zinc-500">
                            Hard Safety (<code className="font-mono">sudo</code>
                            , <code className="font-mono">mkfs</code>,{" "}
                            <code className="font-mono">rm -rf /</code>,{" "}
                            <code className="font-mono">..</code>,{" "}
                            <code className="font-mono">.git</code>/
                            <code className="font-mono">.symphony</code>) is
                            never overridable.
                          </p>
                          <span
                            className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[0.625rem] font-mono font-semibold uppercase tracking-wide ${DECISION_BADGE_STYLES.deny}`}
                          >
                            deny
                          </span>
                        </div>

                        <p className="text-[0.625rem] text-zinc-500">
                          Precedence: Hard Safety → Deny Rules → Allow Rules →
                          Ask Rules → {effectiveProfileOption.name} Profile
                        </p>
                      </div>
                    )}
                  </div>
                </div>

                {/* Bottom Footer of Trust Profile Card: Reset to Global (when workspace overrides Global) */}
                {!isGlobalSelected &&
                  selectedWorkspace &&
                  !isInheritingGlobal &&
                  !isRemoteWorkspaceReadOnly && (
                    <div className="px-4 py-2.5 bg-zinc-900/70 flex flex-wrap items-center justify-between gap-2">
                      <span className="text-[0.6875rem] text-zinc-400">
                        This workspace overrides the Global Default (
                        {getTrustProfileOption(globalProfile).name}).
                      </span>
                      <button
                        type="button"
                        disabled={savingProfile}
                        onClick={() => void handleResetWorkspaceProfile()}
                        className="inline-flex items-center gap-1.5 rounded-full border border-zinc-700 bg-zinc-950/70 hover:bg-zinc-800 px-2.5 py-1 text-xs font-medium text-zinc-200 transition disabled:opacity-50"
                      >
                        <RotateCcw className="h-3 w-3" aria-hidden="true" />
                        Reset to Global
                      </button>
                    </div>
                  )}
              </div>

              {/* Card 2: Scoped Rules */}
              <div
                ref={rulesCardRef}
                className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden divide-y divide-zinc-800/80"
              >
                <div className="px-4 py-3 flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5 flex-wrap">
                    <div className="flex items-center gap-2">
                      <Shield
                        className="h-4 w-4 text-zinc-400"
                        aria-hidden="true"
                      />
                      <h2 className="text-xs font-semibold text-zinc-100">
                        {isGlobalSelected ? "Global Rules" : "Workspace Rules"}{" "}
                        ({filteredScopeRules.length})
                      </h2>
                    </div>
                    <SegmentedControl
                      size="sm"
                      value={decisionFilter}
                      onChange={(v) => setDecisionFilter(v as DecisionFilter)}
                      options={[
                        { value: "all", label: "All" },
                        { value: "allow", label: "Allow" },
                        { value: "ask", label: "Ask" },
                        { value: "deny", label: "Deny" },
                      ]}
                    />
                  </div>

                  {isRemoteWorkspaceReadOnly ? (
                    <span className="rounded-md bg-zinc-800 px-2 py-1 text-[0.6875rem] text-zinc-400">
                      Read-only · {remoteWorkspaceOwnerName}
                    </span>
                  ) : (
                    <button
                      type="button"
                      onClick={() => openCreateRuleInline()}
                      className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-semibold transition-colors ${
                        ruleEditor?.mode === "create"
                          ? "bg-violet-500/20 border border-violet-400/40 text-violet-200"
                          : "bg-violet-600 hover:bg-violet-500 text-white"
                      }`}
                    >
                      <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                      Add Rule
                    </button>
                  )}
                </div>

                {/* Inline New Rule Composer */}
                {!isRemoteWorkspaceReadOnly && ruleEditor?.mode === "create" && (
                  <InlineRuleEditor
                    key={`create-${selectedScopeId}`}
                    mode="create"
                    defaultScopeId={selectedScopeId}
                    workspaces={editableWorkspaces}
                    saving={savingRule}
                    onSave={handleSaveRule}
                    onCancel={() => setRuleEditor(null)}
                  />
                )}

                {loading ? (
                  <div className="p-6 text-center text-xs text-zinc-500">
                    Loading permission rules...
                  </div>
                ) : filteredScopeRules.length === 0 ? (
                  ruleEditor?.mode !== "create" && (
                    <div className="p-6 text-center space-y-1">
                      <p className="text-xs text-zinc-300">
                        No{" "}
                        {decisionFilter === "all" ? "" : `${decisionFilter} `}
                        rules in this scope yet.
                      </p>
                      <p className="text-[0.6875rem] text-zinc-500">
                        Built-in trust profile defaults apply automatically. Add
                        a rule above or click &ldquo;Workspace&rdquo; on any
                        approval prompt in Orchestrate.
                      </p>
                    </div>
                  )
                ) : (
                  filteredScopeRules.map((rule) => {
                    const isEditingThis =
                      ruleEditor?.mode === "edit" &&
                      ruleEditor.ruleId === rule.id;

                    if (isEditingThis && !isRemoteWorkspaceReadOnly) {
                      return (
                        <InlineRuleEditor
                          key={`edit-${rule.id}`}
                          mode="edit"
                          initialRule={rule}
                          defaultScopeId={selectedScopeId}
                          workspaces={editableWorkspaces}
                          saving={savingRule}
                          onSave={handleSaveRule}
                          onCancel={() => setRuleEditor(null)}
                        />
                      );
                    }

                    return (
                      <div
                        key={rule.id}
                        className="px-4 py-3 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2 hover:bg-zinc-950/35 transition-colors"
                      >
                        <button
                          type="button"
                          disabled={isRemoteWorkspaceReadOnly}
                          onClick={() => openEditRuleInline(rule)}
                          className="min-w-0 flex-1 text-left space-y-1 focus:outline-none disabled:cursor-default"
                          title={
                            isRemoteWorkspaceReadOnly
                              ? `Managed on ${remoteWorkspaceOwnerName}`
                              : "Click to edit rule"
                          }
                        >
                          <div className="flex items-center gap-2 flex-wrap">
                            <span
                              className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[0.625rem] font-mono font-semibold uppercase tracking-wide ${DECISION_BADGE_STYLES[rule.decision]}`}
                            >
                              {rule.decision}
                            </span>
                            <code className="font-mono text-xs text-zinc-100 break-all">
                              {formatPermissionMatcher(rule.matcher)}
                            </code>
                          </div>
                          {rule.description && (
                            <p className="text-[0.6875rem] text-zinc-400">
                              {rule.description}
                            </p>
                          )}
                        </button>

                        {!isRemoteWorkspaceReadOnly && (
                          <div className="shrink-0 flex items-center justify-end gap-1">
                            {confirmDeleteId === rule.id ? (
                              <InlineConfirm
                                variant="inline"
                                prompt="Remove rule?"
                                confirmLabel="Remove"
                                onConfirm={() => void handleDeleteRule(rule.id)}
                                onCancel={() => setConfirmDeleteId(null)}
                              />
                            ) : (
                              <>
                                <button
                                  type="button"
                                  onClick={() => openEditRuleInline(rule)}
                                  title="Edit rule"
                                  aria-label="Edit rule"
                                  className="inline-flex items-center gap-1 rounded-full border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 hover:border-zinc-700 px-2 py-1 text-xs font-medium text-zinc-300 hover:text-zinc-100 transition-colors"
                                >
                                  <Pencil
                                    className="h-3 w-3"
                                    aria-hidden="true"
                                  />
                                  Edit
                                </button>
                                <button
                                  type="button"
                                  onClick={() => setConfirmDeleteId(rule.id)}
                                  title="Delete rule"
                                  aria-label="Delete rule"
                                  className="p-1.5 rounded-full text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition-colors"
                                >
                                  <Trash2
                                    className="h-3.5 w-3.5"
                                    aria-hidden="true"
                                  />
                                </button>
                              </>
                            )}
                          </div>
                        )}
                      </div>
                    );
                  })
                )}
              </div>

              {/* Card 3: Inherited Global Rules (Only when viewing a workspace) */}
              {!isGlobalSelected && (
                <div className="rounded-2xl border border-zinc-800 bg-zinc-900/35 overflow-hidden divide-y divide-zinc-800/80">
                  <div className="px-4 py-2.5 flex flex-wrap items-center justify-between gap-2">
                    <button
                      type="button"
                      onClick={() => setShowInheritedGlobal((prev) => !prev)}
                      className="flex items-center gap-2 text-left min-w-0"
                    >
                      {showInheritedGlobal ? (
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
                      <span className="text-xs font-medium text-zinc-300">
                        Inherited from Global Defaults ({globalRules.length})
                      </span>
                      <span className="rounded-md bg-zinc-800 px-1.5 py-0.5 text-[0.625rem] text-zinc-400">
                        Read-only here
                      </span>
                    </button>

                    <button
                      type="button"
                      onClick={() => handleSelectScope("global")}
                      className="text-xs font-medium text-violet-300 hover:text-violet-200 hover:underline shrink-0"
                    >
                      Edit Global Defaults →
                    </button>
                  </div>

                  {showInheritedGlobal &&
                    (globalRules.length === 0 ? (
                      <div className="px-4 py-3 text-[0.6875rem] text-zinc-500">
                        No global custom rules configured.
                      </div>
                    ) : (
                      globalRules.map((rule) => (
                        <div
                          key={rule.id}
                          className="px-4 py-2.5 flex items-center justify-between gap-2 opacity-85"
                        >
                          <div className="flex items-center gap-2 flex-wrap min-w-0">
                            <span
                              className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[0.625rem] font-mono font-semibold uppercase tracking-wide ${DECISION_BADGE_STYLES[rule.decision]}`}
                            >
                              {rule.decision}
                            </span>
                            <code className="font-mono text-xs text-zinc-200 break-all">
                              {formatPermissionMatcher(rule.matcher)}
                            </code>
                          </div>
                          {rule.description && (
                            <span className="text-[0.6875rem] text-zinc-500 truncate max-w-[200px] hidden sm:inline">
                              {rule.description}
                            </span>
                          )}
                        </div>
                      ))
                    ))}
                </div>
              )}
            </div>
          </div>
        </div>
      </div>

    </section>
  );
}
