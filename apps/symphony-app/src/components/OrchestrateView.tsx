import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowUp,
  Brain,
  Check,
  ChevronDown,
  ChevronFirst,
  ChevronLast,
  Clock,
  Copy,
  Download,
  FileAudio,
  FileText,
  FolderGit2,
  FolderOpen,
  MessageSquarePlus,
  Paperclip,
  Pencil,
  Play,
  Plus,
  QrCode,
  Send,
  Square,
  TerminalSquare,
  X,
} from "lucide-react";
import {
  clearWorkspaceMemories,
  deleteWorkspaceMemory,
  isAnyExternalModelId,
  listWorkspaceMemories,
  parseExternalModelId,
  parsePeerExternalModelId,
  recordErrorLog,
  subscribeWorkspaceMemoryEvents,
  upsertWorkspaceMemory,
} from "../api";
import {
  isAndroidHostedWorkspace,
  type AgentMessage,
  type ChatSession,
  type ElectedConductorView,
  type ExternalProviderConfig,
  type FleetOverviewSnapshot,
  type FoundationStatus,
  type LiveStreamBlock,
  type ModelsInventorySnapshot,
  type PairedPeerStatusView,
  type PendingAttachment,
  type QueuedPrompt,
  type RegisteredWorkspace,
  type SupervisorStatus,
  type ThinkingLevel,
  type ToolInvocationRecord,
  type GoalQuestion,
  type GoalQuestionAnswerInput,
  type PermissionApproval,
  type PermissionApprovalStatus,
  type SubagentRun,
} from "../types";
import { formatBytes, listChangeCheckpoints } from "../api";
import type { ChangeCheckpoint } from "../types";
import { ProjectTreePanel } from "./orchestrate/ProjectTreePanel";
import { MetaTag, StatusDot, type SemanticTone } from "./ui/Badge";
import { useToast } from "./ui/Toast";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";
import {
  MAX_ATTACHMENTS_PER_TURN,
  MAX_MEDIA_ATTACHMENT_BYTES,
  MAX_TEXT_ATTACHMENT_BYTES,
  classifyClientFile,
  readFileAsDataUrl,
} from "./orchestrate/attachments";
import { PersistedAttachmentChip } from "./orchestrate/PersistedAttachmentChip";
import {
  RuntimePopover,
  RuntimeSelectorBody,
  RuntimeSelectorTabsHeader,
  THINKING_LEVEL_LABELS,
  THINKING_SHORT_BADGE_LABELS,
  buildLocalExternalOptions,
  buildProxiedExternalOptions,
  resolveModelThinkingCapabilities,
  type RuntimeScopeTab,
} from "./orchestrate/RuntimePopover";
import {
  formatShortTime,
  sessionStatusIndicator,
} from "./orchestrate/formatters";
import {
  MarkdownContent,
  type ExpandPreviewPayload,
} from "./MarkdownContent";
import { CanvasFocusPane } from "./CanvasFocusPane";
import {
  extractHtmlPreviewsFromMarkdown,
  type HtmlPreviewItem,
} from "./HtmlPreviewFrame";
import { ActivityPanel } from "./ToolCallsPanel";
import { ChangeCheckpointsPanel } from "./ChangeCheckpointsPanel";
import {
  buildOrchestrateTimeline,
  collectLiveSubagentIds,
  condenseLiveStreamBlocks,
  condenseTimelineBlocks,
} from "../orchestrateTimeline";
import {
  MemoryWorkspace,
  type MemoryWorkspaceHandle,
} from "./memory/MemoryWorkspace";
import {
  SlashCommandMenu,
  filterSlashCommands,
  parseSlashCommand,
  type SlashCommandOption,
} from "./orchestrate/SlashCommandMenu";
import { QuestionQueueCard } from "./orchestrate/QuestionQueueCard";
import { ApprovalQueueCard } from "./orchestrate/ApprovalQueueCard";
import { TurnDotRail } from "./orchestrate/TurnDotRail";
import { InlineConfirm } from "./ui/InlineConfirm";

export type ProjectAddMode = "none" | "manual_folder";
export type OrchestrateComposeMode = "chat" | "plan" | "agent";

const RAIL_WIDTH_STORAGE_KEY = "symphony.orchestrateRailWidth";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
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
    const raw = window.localStorage.getItem(RAIL_WIDTH_STORAGE_KEY);
    if (raw === null) return RAIL_DEFAULT_WIDTH;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed)) return RAIL_DEFAULT_WIDTH;
    return clampRailWidth(parsed);
  } catch {
    return RAIL_DEFAULT_WIDTH;
  }
}

export interface OrchestrateViewProps {
  status: FoundationStatus;
  fleet: FleetOverviewSnapshot;
  inventory: ModelsInventorySnapshot;
  externalProviders: ExternalProviderConfig[];
  sup: SupervisorStatus;
  electedConductor: ElectedConductorView | null;
  onlineInferencePeers: PairedPeerStatusView[];
  canServeRemotely: boolean;
  canCreateProjects: boolean;
  isTauri: boolean;
  isServingRemoteCompute: boolean;
  isDeviceComputing?: boolean;
  hasMobileNavActivity?: boolean;
  activeTps: number | null;
  lastRoutedLabel: string | null;

  projects: RegisteredWorkspace[];
  expandedProjectIds: Record<string, boolean>;
  activeProjectId: string | null;
  activeProject: RegisteredWorkspace | null;
  projectSessionsMap: Map<string, ChatSession[]>;
  unassignedSessions: ChatSession[];
  sessions: ChatSession[];
  activeGoalId: string | null;
  activeSession: ChatSession | null;
  messages: AgentMessage[];
  toolInvocations: ToolInvocationRecord[];
  liveStreamBlocks: LiveStreamBlock[];
  nodeDisplayLookup: Map<string, string>;

  projectAddMode: ProjectAddMode;
  manualFolderPath: string;
  isProjectBusy: boolean;
  isMeshBusy: boolean;
  mobileProjectsOpen: boolean;

  orchestrateRailOpen: boolean;
  composeMode: OrchestrateComposeMode;
  thinkingLevel: ThinkingLevel;
  routePopoverOpen: boolean;
  modelPopoverOpen: boolean;
  targetNodeId: string;
  selectedModelId: string;
  isModelBusy: string | null;
  promptInput: string;
  pendingAttachments: PendingAttachment[];
  queuedPrompts: QueuedPrompt[];
  pendingQuestions: GoalQuestion[];
  pendingQuestionGoalIds: Record<string, boolean>;
  answeringQuestions: boolean;
  pendingApprovals: PermissionApproval[];
  resolvingApproval: boolean;
  subagents?: SubagentRun[];
  onCancelSubagent?: (subagentId: string) => void | Promise<void>;
  bundleSyncNonce?: number;
  isGenerating: boolean;
  generatingGoalIds: Record<string, boolean>;
  unreadGoalIds: Record<string, boolean>;
  chatErrorByGoal: Record<string, string>;

  composerControlsRef: RefObject<HTMLDivElement | null>;
  promptTextareaRef: RefObject<HTMLTextAreaElement | null>;

  onSetSection: (
    section:
      | "orchestrate"
      | "skills"
      | "models"
      | "providers"
      | "mesh"
      | "settings",
  ) => void;
  onSetProjectAddMode: (mode: ProjectAddMode) => void;
  onSetManualFolderPath: (v: string) => void;
  onSetMobileProjectsOpen: (v: boolean) => void;
  onOpenMobileNav?: () => void;
  onToggleRail: () => void;
  onSetComposeMode: (mode: OrchestrateComposeMode) => void;
  onSetThinkingLevel: (level: ThinkingLevel) => void;
  onSetRoutePopoverOpen: (v: boolean) => void;
  onSetModelPopoverOpen: (v: boolean) => void;
  onSetTargetNodeId: (id: string) => void;
  onSetSelectedModelId: (id: string) => void;
  onSetPromptInput: (v: string) => void;
  onAddAttachments: (items: PendingAttachment[]) => void;
  onRemoveAttachment: (localId: string) => void;
  onSetActiveGoalId: (id: string | null) => void;
  onSetActiveProjectId: (id: string | null) => void;
  onClearAllUnread: () => void;

  onToggleProjectExpanded: (projectId: string) => void;
  onSelectProjectFolder: () => void;
  onAddManualFolder: (e: FormEvent) => void;
  onRemoveProject: (project: RegisteredWorkspace) => void;
  onCreateSession: (
    projectId?: string | null,
    options?: {
      composeMode?: OrchestrateComposeMode;
      initialPrompt?: string;
    },
  ) => void;
  onDeleteSession: (goalId: string) => void;
  onSyncFleet: () => void;
  onLoadModel: (modelId: string) => void;
  onSendPrompt: () => void;
  onStopGeneration: () => void;
  onRemoveQueuedPrompt: (id: string) => void;
  onEditQueuedPrompt: (id: string) => void;
  onClearQueuedPrompts: () => void;
  onRunNextQueuedPrompt: () => void;
  onSendQueuedPromptNow: (id: string) => void;
  onAnswerQuestions: (answers: GoalQuestionAnswerInput[]) => void | Promise<void>;
  onDismissQuestions: () => void | Promise<void>;
  onResolveApproval: (
    approval: PermissionApproval,
    status: PermissionApprovalStatus,
  ) => void | Promise<void>;
  onTriggerFastYield: () => void;
}

const MODE_OPTIONS: ReadonlyArray<{
  id: OrchestrateComposeMode;
  label: string;
  description: string;
}> = [
  { id: "chat", label: "Chat", description: "Direct conversation without tools" },
  { id: "plan", label: "Plan", description: "Read-only inspection & plan draft" },
  { id: "agent", label: "Agent", description: "Full tools, skills & MCP access" },
];

export function OrchestrateView(props: OrchestrateViewProps) {
  const {
    status,
    fleet,
    inventory,
    externalProviders,
    sup,
    electedConductor,
    onlineInferencePeers,
    canServeRemotely,
    canCreateProjects,
    isTauri,
    isServingRemoteCompute,
    isDeviceComputing = false,
    hasMobileNavActivity = false,
    activeTps,
    projects,
    expandedProjectIds,
    activeProject,
    projectSessionsMap,
    unassignedSessions,
    sessions,
    activeGoalId,
    activeSession,
    messages,
    toolInvocations,
    liveStreamBlocks,
    nodeDisplayLookup,
    projectAddMode,
    manualFolderPath,
    isProjectBusy,
    isMeshBusy,
    mobileProjectsOpen,
    orchestrateRailOpen,
    composeMode,
    thinkingLevel,
    routePopoverOpen,
    targetNodeId,
    selectedModelId,
    isModelBusy,
    promptInput,
    pendingAttachments,
    queuedPrompts,
    pendingQuestions,
    pendingQuestionGoalIds,
    answeringQuestions,
    pendingApprovals,
    resolvingApproval,
    subagents = [],
    onCancelSubagent,
    bundleSyncNonce = 0,
    isGenerating,
    generatingGoalIds,
    unreadGoalIds,
    chatErrorByGoal,
    composerControlsRef,
    promptTextareaRef,
    onSetSection,
    onSetProjectAddMode,
    onSetManualFolderPath,
    onSetMobileProjectsOpen,
    onOpenMobileNav,
    onToggleRail,
    onSetComposeMode,
    onSetThinkingLevel,
    onSetRoutePopoverOpen,
    onSetModelPopoverOpen,
    onSetTargetNodeId,
    onSetSelectedModelId,
    onSetPromptInput,
    onAddAttachments,
    onRemoveAttachment,
    onSetActiveGoalId,
    onSetActiveProjectId,
    onClearAllUnread,
    onToggleProjectExpanded,
    onSelectProjectFolder,
    onAddManualFolder,
    onRemoveProject,
    onCreateSession,
    onDeleteSession,
    onSyncFleet,
    onLoadModel,
    onSendPrompt,
    onStopGeneration,
    onRemoveQueuedPrompt,
    onEditQueuedPrompt,
    onClearQueuedPrompts,
    onRunNextQueuedPrompt,
    onSendQueuedPromptNow,
    onAnswerQuestions,
    onDismissQuestions,
    onResolveApproval,
    onTriggerFastYield,
  } = props;

  const [mobileRuntimeSheetOpen, setMobileRuntimeSheetOpen] = useState(false);
  const [mobileRuntimeTab, setMobileRuntimeTab] =
    useState<RuntimeScopeTab>("local_mesh");
  const [mobileExternalSearch, setMobileExternalSearch] = useState("");
  const [mobileThinkingExpanded, setMobileThinkingExpanded] = useState(false);
  const [runtimeSheetDragY, setRuntimeSheetDragY] = useState(0);
  const runtimeSheetDragRef = useRef<{
    pointerId: number;
    startY: number;
  } | null>(null);
  const [attachmentError, setAttachmentError] = useState<string | null>(null);
  const [isDraggingFiles, setIsDraggingFiles] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const [railWidth, setRailWidth] = useState<number>(readStoredRailWidth);
  const [isResizingRail, setIsResizingRail] = useState(false);
  const railDragRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
  } | null>(null);

  const persistRailWidth = useCallback((width: number) => {
    try {
      window.localStorage.setItem(RAIL_WIDTH_STORAGE_KEY, String(width));
    } catch {
      // Ignore storage quota or sandbox errors
    }
  }, []);

  useEffect(() => {
    function handleWindowResize() {
      if (window.innerWidth < 1024) return;
      const containerWidth = splitContainerRef.current?.clientWidth;
      if (!containerWidth) return;
      setRailWidth((prev) => clampRailWidth(prev, containerWidth));
    }
    window.addEventListener("resize", handleWindowResize);
    return () => window.removeEventListener("resize", handleWindowResize);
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
      const containerWidth = splitContainerRef.current?.clientWidth;
      const next = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerWidth,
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
      const containerWidth = splitContainerRef.current?.clientWidth;
      const finalWidth = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerWidth,
      );
      setRailWidth(finalWidth);
      persistRailWidth(finalWidth);
      railDragRef.current = null;
      setIsResizingRail(false);
    },
    [persistRailWidth],
  );

  const handleRailResizeDoubleClick = useCallback(() => {
    const containerWidth = splitContainerRef.current?.clientWidth;
    const resetWidth = clampRailWidth(RAIL_DEFAULT_WIDTH, containerWidth);
    setRailWidth(resetWidth);
    persistRailWidth(resetWidth);
  }, [persistRailWidth]);

  const handleRailResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      let next: number | null = null;
      const containerWidth = splitContainerRef.current?.clientWidth;
      if (e.key === "ArrowLeft") {
        next = clampRailWidth(railWidth - RAIL_KEYBOARD_STEP, containerWidth);
      } else if (e.key === "ArrowRight") {
        next = clampRailWidth(railWidth + RAIL_KEYBOARD_STEP, containerWidth);
      } else if (e.key === "Home" || e.key === "0") {
        next = clampRailWidth(RAIL_DEFAULT_WIDTH, containerWidth);
      }
      if (next === null) return;
      e.preventDefault();
      setRailWidth(next);
      persistRailWidth(next);
    },
    [persistRailWidth, railWidth],
  );

  const activeRouteCapabilities = useMemo(() => {
    const parsedPeerExt = parsePeerExternalModelId(selectedModelId);
    if (parsedPeerExt) {
      const peer = fleet.paired_peers.find(
        (p) => p.online && p.node_id === parsedPeerExt.peerNodeId,
      );
      const prov = peer?.shared_external_providers?.find(
        (p) => p.id === parsedPeerExt.providerId,
      );
      const mod = prov?.models.find((m) => m.id === parsedPeerExt.modelId);
      if (mod) {
        return {
          vision: Boolean(mod.supports_vision),
          audio: false,
        };
      }
    }
    const parsedExt = parseExternalModelId(selectedModelId);
    if (parsedExt) {
      const prov = externalProviders.find(
        (p) => p.enabled && p.id === parsedExt.providerId,
      );
      const mod = prov?.models.find((m) => m.id === parsedExt.modelId);
      if (mod) {
        return {
          vision: Boolean(mod.supports_vision),
          audio: false,
        };
      }
    }

    const checkLocalModel = () => {
      if (sup.state === "ready") {
        return {
          vision: Boolean(sup.supports_vision),
          audio: Boolean(sup.supports_audio),
        };
      }
      const chosen =
        inventory.installed.find((m) => m.model_id === selectedModelId) ??
        inventory.installed[0];
      if (!chosen) return { vision: false, audio: false };
      return {
        vision: Boolean(chosen.supports_vision && chosen.mmproj_path),
        audio: Boolean(chosen.supports_audio && chosen.mmproj_path),
      };
    };

    if (targetNodeId === "local" || targetNodeId === status.node_id) {
      return checkLocalModel();
    }
    if (targetNodeId && targetNodeId !== "auto") {
      const peer = onlineInferencePeers.find((p) => p.node_id === targetNodeId);
      return {
        vision: Boolean(peer?.manifest?.compute.supports_vision),
        audio: Boolean(peer?.manifest?.compute.supports_audio),
      };
    }
    // Auto mode: capable if local or any online inference peer supports the modality.
    const local = checkLocalModel();
    return {
      vision:
        local.vision ||
        onlineInferencePeers.some((p) =>
          Boolean(p.manifest?.compute.supports_vision),
        ),
      audio:
        local.audio ||
        onlineInferencePeers.some((p) =>
          Boolean(p.manifest?.compute.supports_audio),
        ),
    };
  }, [
    externalProviders,
    fleet.paired_peers,
    inventory.installed,
    onlineInferencePeers,
    selectedModelId,
    status.node_id,
    sup.state,
    sup.supports_audio,
    sup.supports_vision,
    targetNodeId,
  ]);

  const handleFilesSelected = useCallback(
    async (fileList: FileList | File[]) => {
      setAttachmentError(null);
      const files = Array.from(fileList);
      if (files.length === 0) return;

      const remaining = MAX_ATTACHMENTS_PER_TURN - pendingAttachments.length;
      if (remaining <= 0) {
        setAttachmentError(
          `At most ${MAX_ATTACHMENTS_PER_TURN} files can be attached per message.`,
        );
        return;
      }

      const accepted: PendingAttachment[] = [];
      for (const file of files.slice(0, remaining)) {
        const kind = classifyClientFile(file);
        const maxBytes =
          kind === "text"
            ? MAX_TEXT_ATTACHMENT_BYTES
            : MAX_MEDIA_ATTACHMENT_BYTES;
        if (file.size > maxBytes) {
          setAttachmentError(
            `'${file.name}' exceeds the ${kind === "text" ? "256 KiB" : "10 MiB"} limit.`,
          );
          continue;
        }
        try {
          if (kind === "text") {
            const textContent = await file.text();
            accepted.push({
              localId: `att-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
              kind,
              filename: file.name || "attachment.txt",
              mimeType: file.type || "text/plain",
              sizeBytes: file.size,
              previewDataUrl: null,
              input: {
                filename: file.name || "attachment.txt",
                mime_type: file.type || "text/plain",
                kind,
                text_content: textContent,
              },
            });
          } else {
            const dataUrl = await readFileAsDataUrl(file);
            const commaIdx = dataUrl.indexOf(",");
            const b64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl;
            const mime =
              file.type || (kind === "image" ? "image/png" : "audio/wav");
            accepted.push({
              localId: `att-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
              kind,
              filename:
                file.name || (kind === "image" ? "image.png" : "audio.wav"),
              mimeType: mime,
              sizeBytes: file.size,
              previewDataUrl: kind === "image" ? dataUrl : null,
              input: {
                filename:
                  file.name || (kind === "image" ? "image.png" : "audio.wav"),
                mime_type: mime,
                kind,
                data_base64: b64,
              },
            });
          }
        } catch (err) {
          const msg = `Failed to read '${file.name}': ${String(err)}`;
          setAttachmentError(msg);
          void recordErrorLog({
            level: "error",
            source: "ui::attachments",
            message: msg,
          });
        }
      }

      if (accepted.length > 0) {
        onAddAttachments(accepted);
      }
    },
    [onAddAttachments, pendingAttachments.length],
  );

  const handleComposerPaste = useCallback(
    (e: ClipboardEvent<HTMLTextAreaElement>) => {
      const items = Array.from(e.clipboardData?.items ?? []);
      const mediaFiles: File[] = [];
      for (const item of items) {
        if (item.kind === "file") {
          const f = item.getAsFile();
          if (f) mediaFiles.push(f);
        }
      }
      if (mediaFiles.length > 0) {
        e.preventDefault();
        void handleFilesSelected(mediaFiles);
      }
    },
    [handleFilesSelected],
  );

  const handleComposerDragOver = useCallback(
    (e: DragEvent<HTMLDivElement>) => {
      if (e.dataTransfer?.types?.includes("Files")) {
        e.preventDefault();
        if (!isDraggingFiles) setIsDraggingFiles(true);
      }
    },
    [isDraggingFiles],
  );

  const handleComposerDragLeave = useCallback(() => {
    setIsDraggingFiles(false);
  }, []);

  const handleComposerDrop = useCallback(
    (e: DragEvent<HTMLDivElement>) => {
      e.preventDefault();
      setIsDraggingFiles(false);
      if (e.dataTransfer?.files && e.dataTransfer.files.length > 0) {
        void handleFilesSelected(e.dataTransfer.files);
      }
    },
    [handleFilesSelected],
  );

  const hasPendingMediaUnsupported = useMemo(() => {
    const needsVision = pendingAttachments.some((a) => a.kind === "image");
    const needsAudio = pendingAttachments.some((a) => a.kind === "audio");
    if (needsVision && !activeRouteCapabilities.vision) {
      return "Selected model/route does not have vision (mmproj) enabled. Download its projector in Models or switch to a vision-capable peer.";
    }
    if (needsAudio && !activeRouteCapabilities.audio) {
      return "Selected model/route does not support audio input (e.g. Gemma 4 E2B/E4B with projector).";
    }
    return null;
  }, [activeRouteCapabilities, pendingAttachments]);

  const canSendCurrentDraft =
    Boolean(promptInput.trim()) || pendingAttachments.length > 0;
  const [modePopoverOpen, setModePopoverOpen] = useState(false);
  const [thinkingPopoverOpen, setThinkingPopoverOpen] = useState(false);
  const [canvasPreviewIndex, setCanvasPreviewIndex] = useState<number | null>(
    null,
  );
  const [adhocCanvasPreview, setAdhocCanvasPreview] =
    useState<HtmlPreviewItem | null>(null);
  const [copiedTurnId, setCopiedTurnId] = useState<string | null>(null);
  const [activeMemoryProjectId, setActiveMemoryProjectId] = useState<
    string | null
  >(null);
  const [memoryCountByProject, setMemoryCountByProject] = useState<
    Record<string, number>
  >({});
  const memoryWorkspaceRef = useRef<MemoryWorkspaceHandle | null>(null);
  const returnToMobileProjectsRef = useRef(false);
  const activeMemoryProject = useMemo(
    () =>
      activeMemoryProjectId
        ? projects.find((p) => p.id === activeMemoryProjectId) ?? null
        : null,
    [activeMemoryProjectId, projects],
  );
  useEffect(() => {
    if (
      activeMemoryProjectId &&
      !projects.some((p) => p.id === activeMemoryProjectId)
    ) {
      setActiveMemoryProjectId(null);
    }
  }, [activeMemoryProjectId, projects]);
  useEffect(() => {
    const projectId = activeProject?.id;
    if (!projectId) return;
    let cancelled = false;
    void listWorkspaceMemories(status.daemon_port, projectId)
      .then((mems) => {
        if (!cancelled) {
          setMemoryCountByProject((prev) =>
            prev[projectId] === mems.length
              ? prev
              : { ...prev, [projectId]: mems.length },
          );
        }
      })
      .catch(() => {
        // Non-fatal; MemoryWorkspace handles errors when opened.
      });
    return () => {
      cancelled = true;
    };
  }, [activeProject?.id, status.daemon_port]);
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void subscribeWorkspaceMemoryEvents(({ workspace_id }) => {
      if (!active || !workspace_id) return;
      void listWorkspaceMemories(status.daemon_port, workspace_id)
        .then((mems) => {
          if (!active) return;
          setMemoryCountByProject((prev) =>
            prev[workspace_id] === mems.length
              ? prev
              : { ...prev, [workspace_id]: mems.length },
          );
        })
        .catch(() => {
          // Non-fatal; MemoryWorkspace handles errors when opened.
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
  }, [status.daemon_port]);
  const toast = useToast();
  const [slashMenuDismissed, setSlashMenuDismissed] = useState(false);
  const [slashSelectedIndex, setSlashSelectedIndex] = useState(0);
  const [pendingClearWorkspaceConfirm, setPendingClearWorkspaceConfirm] =
    useState(false);
  const [clearingWorkspaceFromSlash, setClearingWorkspaceFromSlash] =
    useState(false);

  const slashOptions = useMemo(
    () => (slashMenuDismissed ? [] : filterSlashCommands(promptInput)),
    [promptInput, slashMenuDismissed],
  );

  useEffect(() => {
    setSlashMenuDismissed(false);
    setSlashSelectedIndex(0);
  }, [promptInput]);

  const showSlashNotice = useCallback(
    (tone: "info" | "error", text: string) => {
      if (tone === "error") {
        toast.error(text);
      } else {
        toast.info(text);
      }
    },
    [toast],
  );

  const openMemoryForProject = useCallback(
    (projectId: string | null, options?: { fromMobileTree?: boolean }) => {
      if (!projectId) {
        showSlashNotice(
          "error",
          "Select a project workspace to view or edit workspace memory.",
        );
        return;
      }
      setActiveMemoryProjectId(projectId);
      onSetActiveProjectId(projectId);
      if (options?.fromMobileTree) {
        onSetMobileProjectsOpen(false);
      }
    },
    [onSetActiveProjectId, onSetMobileProjectsOpen, showSlashNotice],
  );

  const handleCloseMemoryPane = useCallback(
    (returnToMobileProjects: boolean) => {
      returnToMobileProjectsRef.current = returnToMobileProjects;
      if (memoryWorkspaceRef.current) {
        memoryWorkspaceRef.current.requestClose();
      } else {
        setActiveMemoryProjectId(null);
        if (returnToMobileProjects) {
          returnToMobileProjectsRef.current = false;
          onSetMobileProjectsOpen(true);
        }
      }
    },
    [onSetMobileProjectsOpen],
  );

  const handleMemoryStatusNotice = useCallback(
    (msg: string) => showSlashNotice("info", msg),
    [showSlashNotice],
  );

  const handleMemoryCountChange = useCallback(
    (count: number) => {
      if (!activeMemoryProjectId) return;
      setMemoryCountByProject((prev) =>
        prev[activeMemoryProjectId] === count
          ? prev
          : { ...prev, [activeMemoryProjectId]: count },
      );
    },
    [activeMemoryProjectId],
  );

  const handleMemoryRequestClose = useCallback(() => {
    setActiveMemoryProjectId(null);
    if (returnToMobileProjectsRef.current) {
      returnToMobileProjectsRef.current = false;
      onSetMobileProjectsOpen(true);
    }
  }, [onSetMobileProjectsOpen]);

  const handleMemoryHandoff = useCallback(
    (handoff: { mode: "plan" | "agent"; prompt: string }) => {
      if (!activeMemoryProjectId) return;
      const targetProjectId = activeMemoryProjectId;
      setActiveMemoryProjectId(null);
      returnToMobileProjectsRef.current = false;
      onCreateSession(targetProjectId, {
        composeMode: handoff.mode,
        initialPrompt: handoff.prompt,
      });
    },
    [activeMemoryProjectId, onCreateSession],
  );

  const executeSlashCommand = useCallback(
    async (rawInput: string): Promise<boolean> => {
      const parsed = parseSlashCommand(rawInput);
      if (!parsed) return false;

      if (parsed.kind === "error") {
        showSlashNotice("error", parsed.message);
        return true;
      }

      if (parsed.kind === "open_memory") {
        openMemoryForProject(activeProject?.id ?? null);
        onSetPromptInput("");
        return true;
      }

      if (parsed.kind === "clear_memory") {
        if (!activeProject) {
          showSlashNotice(
            "error",
            "Select a project workspace before clearing workspace memory.",
          );
          return true;
        }
        setPendingClearWorkspaceConfirm(true);
        onSetPromptInput("");
        return true;
      }

      if (parsed.kind === "set_memory") {
        try {
          if (!activeProject) {
            showSlashNotice(
              "error",
              "Select a project workspace before saving workspace memory.",
            );
            return true;
          }
          const saved = await upsertWorkspaceMemory(
            status.daemon_port,
            activeProject.id,
            parsed.key,
            parsed.content,
          );
          onSetPromptInput("");
          showSlashNotice(
            "info",
            `Saved workspace memory "${saved.key}" for ${activeProject.name}.`,
          );
        } catch (e) {
          showSlashNotice(
            "error",
            e instanceof Error ? e.message : String(e),
          );
        }
        return true;
      }

      if (parsed.kind === "delete_memory") {
        try {
          if (!activeProject) {
            showSlashNotice(
              "error",
              "Select a project workspace before deleting workspace memory.",
            );
            return true;
          }
          const items = await listWorkspaceMemories(
            status.daemon_port,
            activeProject.id,
          );
          const target = items.find((m) => m.key === parsed.key);
          if (!target) {
            showSlashNotice(
              "error",
              `No workspace memory found with key "${parsed.key}".`,
            );
            return true;
          }
          await deleteWorkspaceMemory(
            status.daemon_port,
            activeProject.id,
            target.id,
          );
          onSetPromptInput("");
          showSlashNotice(
            "info",
            `Deleted workspace memory "${parsed.key}".`,
          );
        } catch (e) {
          showSlashNotice(
            "error",
            e instanceof Error ? e.message : String(e),
          );
        }
        return true;
      }

      return false;
    },
    [
      activeProject,
      onSetPromptInput,
      showSlashNotice,
      status.daemon_port,
    ],
  );

  const handleSelectSlashOption = useCallback(
    (opt: SlashCommandOption) => {
      if (opt.executeImmediately) {
        void executeSlashCommand(opt.insertText);
      } else {
        onSetPromptInput(opt.insertText);
        setSlashMenuDismissed(true);
        promptTextareaRef.current?.focus();
      }
    },
    [executeSlashCommand, onSetPromptInput],
  );

  const [manualComposerHeight, setManualComposerHeight] = useState<
    number | null
  >(null);
  const [isResizingComposer, setIsResizingComposer] = useState(false);
  const composerResizeStateRef = useRef<{
    startY: number;
    startHeight: number;
  } | null>(null);
  const lastComposerHeightRef = useRef<number>(0);
  const lastComposerWidthRef = useRef<number>(0);

  const handleSubmitComposer = useCallback(() => {
    setModePopoverOpen(false);
    setManualComposerHeight(null);
    if (promptInput.trim().startsWith("/")) {
      void executeSlashCommand(promptInput).then((handled) => {
        if (!handled) {
          onSendPrompt();
        }
      });
      return;
    }
    onSendPrompt();
  }, [executeSlashCommand, onSendPrompt, promptInput]);

  const handleConfirmClearWorkspaceFromSlash = useCallback(async () => {
    if (!activeProject) {
      setPendingClearWorkspaceConfirm(false);
      return;
    }
    setClearingWorkspaceFromSlash(true);
    try {
      const res = await clearWorkspaceMemories(
        status.daemon_port,
        activeProject.id,
      );
      setPendingClearWorkspaceConfirm(false);
      showSlashNotice(
        "info",
        `Cleared ${res.cleared} workspace memory note${res.cleared === 1 ? "" : "s"} for ${activeProject.name}.`,
      );
    } catch (e) {
      setPendingClearWorkspaceConfirm(false);
      showSlashNotice("error", e instanceof Error ? e.message : String(e));
    } finally {
      setClearingWorkspaceFromSlash(false);
    }
  }, [activeProject, showSlashNotice, status.daemon_port]);

  const messagesScrollRef = useRef<HTMLDivElement | null>(null);
  const messagesContentRef = useRef<HTMLDivElement | null>(null);
  const shouldAutoScrollRef = useRef(true);
  const lastScrollTopRef = useRef(0);
  const wasOutputtingRef = useRef(false);
  const pendingInitialScrollRef = useRef(true);
  const lastScrolledGoalIdRef = useRef<string | null | undefined>(undefined);

  const isAutonomousPipelineActive =
    activeSession?.status === "planning" ||
    (activeSession?.status === "running" && Boolean(activeSession.worktree_path));

  const isAgentOutputting = isGenerating || isAutonomousPipelineActive;
  const isAgentOutputtingRef = useRef(isAgentOutputting);
  isAgentOutputtingRef.current = isAgentOutputting;

  const scrollMessagesToBottom = useCallback(() => {
    const el = messagesScrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    lastScrollTopRef.current = el.scrollTop;
  }, []);

  const liveMatchedSubagentIds = useMemo(
    () =>
      isGenerating
        ? collectLiveSubagentIds(liveStreamBlocks, subagents)
        : new Set<string>(),
    [isGenerating, liveStreamBlocks, subagents],
  );

  const timeline = useMemo(
    () =>
      buildOrchestrateTimeline(messages, toolInvocations, subagents, {
        excludeSubagentIds: liveMatchedSubagentIds,
        isGenerating,
      }),
    [messages, toolInvocations, subagents, liveMatchedSubagentIds, isGenerating],
  );

  const condensedLiveBlocks = useMemo(() => {
    const activeUnmatched = subagents.filter(
      (sa) => sa.status === "running" || sa.status === "paused_approval",
    );
    return condenseLiveStreamBlocks(
      liveStreamBlocks,
      subagents,
      activeUnmatched,
    );
  }, [liveStreamBlocks, subagents]);

  const userTurns = useMemo(
    () =>
      timeline
        .filter(
          (entry): entry is Extract<typeof entry, { kind: "user" }> =>
            entry.kind === "user",
        )
        .map((entry) => {
          const raw = entry.message.content.replace(/\s+/g, " ").trim();
          const preview =
            raw.length > 56
              ? `${raw.slice(0, 56)}…`
              : raw ||
                (entry.message.attachments?.length
                  ? `${entry.message.attachments.length} attachment${entry.message.attachments.length === 1 ? "" : "s"}`
                  : "");
          return { id: entry.id, preview };
        }),
    [timeline],
  );

  const [activeUserTurnIndex, setActiveUserTurnIndex] = useState(0);
  const turnScrollRafRef = useRef<number | null>(null);

  const syncActiveUserTurnFromScroll = useCallback(() => {
    const el = messagesScrollRef.current;
    if (!el || userTurns.length < 2) return;

    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (distanceFromBottom <= 8) {
      setActiveUserTurnIndex(userTurns.length - 1);
      return;
    }

    const turnNodes = el.querySelectorAll<HTMLElement>("[data-user-turn-id]");
    if (turnNodes.length === 0) return;

    const paneRect = el.getBoundingClientRect();
    const anchorY = paneRect.top + paneRect.height * 0.35;
    let activeIdx = 0;

    turnNodes.forEach((node, idx) => {
      if (node.getBoundingClientRect().top <= anchorY) {
        activeIdx = idx;
      }
    });

    setActiveUserTurnIndex(activeIdx);
  }, [userTurns.length]);

  const scheduleSyncActiveUserTurn = useCallback(() => {
    if (turnScrollRafRef.current !== null) return;
    turnScrollRafRef.current = window.requestAnimationFrame(() => {
      turnScrollRafRef.current = null;
      syncActiveUserTurnFromScroll();
    });
  }, [syncActiveUserTurnFromScroll]);

  useEffect(() => {
    return () => {
      if (turnScrollRafRef.current !== null) {
        window.cancelAnimationFrame(turnScrollRafRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (userTurns.length < 2) {
      setActiveUserTurnIndex(0);
      return;
    }
    if (shouldAutoScrollRef.current) {
      setActiveUserTurnIndex(userTurns.length - 1);
    } else {
      scheduleSyncActiveUserTurn();
    }
  }, [activeGoalId, userTurns.length, scheduleSyncActiveUserTurn]);

  const handleJumpToTurn = useCallback(
    (turnId: string, index: number) => {
      const container = messagesScrollRef.current;
      if (!container) return;
      const target = Array.from(
        container.querySelectorAll<HTMLElement>("[data-user-turn-id]"),
      ).find((node) => node.dataset.userTurnId === turnId);
      if (!target) return;

      shouldAutoScrollRef.current = index === userTurns.length - 1;
      pendingInitialScrollRef.current = false;
      setActiveUserTurnIndex(index);
      target.scrollIntoView({ behavior: "smooth", block: "start" });
    },
    [userTurns.length],
  );

  const handleMessagesScroll = useCallback(() => {
    const el = messagesScrollRef.current;
    if (!el) return;
    const currentScrollTop = el.scrollTop;
    const distanceFromBottom =
      el.scrollHeight - currentScrollTop - el.clientHeight;
    const prevScrollTop = lastScrollTopRef.current;
    lastScrollTopRef.current = currentScrollTop;

    // Ignore bounce/overscroll at the very bottom (e.g. macOS rubber-banding).
    if (distanceFromBottom <= 8) {
      shouldAutoScrollRef.current = true;
      scheduleSyncActiveUserTurn();
      return;
    }

    // If the user scrolled upward away from the bottom, stop following output.
    if (currentScrollTop < prevScrollTop - 2) {
      shouldAutoScrollRef.current = false;
      pendingInitialScrollRef.current = false;
      scheduleSyncActiveUserTurn();
      return;
    }

    // If the user scrolled back down near the bottom, resume following output.
    if (distanceFromBottom <= 32 && currentScrollTop >= prevScrollTop) {
      shouldAutoScrollRef.current = true;
    }

    scheduleSyncActiveUserTurn();
  }, [scheduleSyncActiveUserTurn]);

  const sessionPreviews = useMemo<HtmlPreviewItem[]>(() => {
    const items: HtmlPreviewItem[] = [];
    for (const entry of timeline) {
      if (entry.kind === "user") continue;
      for (const block of entry.blocks) {
        if (block.kind !== "text") continue;
        const extracted = extractHtmlPreviewsFromMarkdown(
          block.message.content,
        );
        extracted.forEach((ex, idx) => {
          items.push({
            id: `${block.id}-preview-${idx}`,
            code: ex.code,
            language: ex.language,
            title: ex.title,
          });
        });
      }
    }
    return items;
  }, [timeline]);

  // Reset transient per-chat UI state when switching chat sessions.
  useEffect(() => {
    setCanvasPreviewIndex(null);
    setAdhocCanvasPreview(null);
    setAttachmentError(null);
    setIsDraggingFiles(false);
    setModePopoverOpen(false);
    setThinkingPopoverOpen(false);
    setMobileRuntimeSheetOpen(false);
    shouldAutoScrollRef.current = true;
    lastScrollTopRef.current = 0;
    wasOutputtingRef.current = false;
  }, [activeGoalId]);

  const [liveAnnouncement, setLiveAnnouncement] = useState("");
  const prevGeneratingRef = useRef(false);
  const announcedToolIdsRef = useRef<Set<string>>(new Set());

  useEffect(() => {
    announcedToolIdsRef.current.clear();
    prevGeneratingRef.current = isGenerating;
    setLiveAnnouncement("");
  }, [activeGoalId]);

  useEffect(() => {
    const wasGenerating = prevGeneratingRef.current;
    if (isGenerating && !wasGenerating) {
      announcedToolIdsRef.current.clear();
      setLiveAnnouncement("Generating response…");
    } else if (isGenerating) {
      let newestToolName: string | null = null;
      for (const block of liveStreamBlocks) {
        if (block.kind !== "tools") continue;
        for (const item of block.items) {
          if (!announcedToolIdsRef.current.has(item.id)) {
            announcedToolIdsRef.current.add(item.id);
            newestToolName = item.tool_name;
          }
        }
      }
      if (newestToolName) {
        setLiveAnnouncement(`Running tool: ${newestToolName}…`);
      }
    } else if (!isGenerating && wasGenerating) {
      announcedToolIdsRef.current.clear();
      setLiveAnnouncement(
        activeSession?.status === "failed"
          ? "Response failed."
          : "Response complete.",
      );
    }
    prevGeneratingRef.current = isGenerating;
  }, [isGenerating, liveStreamBlocks, activeSession?.status]);

  const [goalCheckpoints, setGoalCheckpoints] = useState<ChangeCheckpoint[]>(
    [],
  );
  const prevGeneratingCheckpointsRef = useRef(false);

  const refreshGoalCheckpoints = useCallback(async () => {
    if (!activeGoalId) {
      setGoalCheckpoints([]);
      return;
    }
    try {
      const list = await listChangeCheckpoints(status.daemon_port, {
        goalId: activeGoalId,
      });
      setGoalCheckpoints(list);
    } catch {
      // Non-fatal: older daemons or non-git sessions may not have checkpoints.
    }
  }, [activeGoalId, status.daemon_port]);

  useEffect(() => {
    void refreshGoalCheckpoints();
  }, [refreshGoalCheckpoints, timeline.length, bundleSyncNonce]);

  useEffect(() => {
    const wasGenerating = prevGeneratingCheckpointsRef.current;
    prevGeneratingCheckpointsRef.current = isGenerating;
    if (!isGenerating && wasGenerating) {
      void refreshGoalCheckpoints();
    }
  }, [isGenerating, refreshGoalCheckpoints]);

  const hasChatContent =
    timeline.length > 0 || liveStreamBlocks.length > 0 || isGenerating;

  // Load into the bottom scroll position when switching chats (both cached and async-loaded).
  useLayoutEffect(() => {
    if (lastScrolledGoalIdRef.current !== activeGoalId) {
      lastScrolledGoalIdRef.current = activeGoalId;
      shouldAutoScrollRef.current = true;
      lastScrollTopRef.current = 0;
      pendingInitialScrollRef.current = true;
    }

    if (
      !pendingInitialScrollRef.current ||
      !shouldAutoScrollRef.current ||
      canvasPreviewIndex !== null ||
      !hasChatContent
    ) {
      return;
    }

    scrollMessagesToBottom();
  }, [
    activeGoalId,
    hasChatContent,
    timeline,
    liveStreamBlocks,
    canvasPreviewIndex,
    scrollMessagesToBottom,
  ]);

  // End the initial-load scroll settle window shortly after content appears.
  useEffect(() => {
    if (
      !pendingInitialScrollRef.current ||
      canvasPreviewIndex !== null ||
      !hasChatContent
    ) {
      return;
    }
    const timer = window.setTimeout(() => {
      pendingInitialScrollRef.current = false;
    }, 300);
    return () => window.clearTimeout(timer);
  }, [activeGoalId, hasChatContent, canvasPreviewIndex]);

  // Auto-scroll while the agent is outputting unless the user scrolled away from the bottom.
  useEffect(() => {
    const startedOutputting = isAgentOutputting && !wasOutputtingRef.current;
    const justFinishedOutputting = !isAgentOutputting && wasOutputtingRef.current;
    wasOutputtingRef.current = isAgentOutputting;

    if (startedOutputting) {
      shouldAutoScrollRef.current = true;
    }

    if (
      (isAgentOutputting || justFinishedOutputting) &&
      shouldAutoScrollRef.current &&
      canvasPreviewIndex === null
    ) {
      scrollMessagesToBottom();
    }
  }, [
    isAgentOutputting,
    liveStreamBlocks,
    timeline,
    canvasPreviewIndex,
    scrollMessagesToBottom,
  ]);

  // Also track async height changes (markdown blocks, images, tool panels) while outputting.
  useEffect(() => {
    if (canvasPreviewIndex !== null || !hasChatContent) return;
    const contentEl = messagesContentRef.current;
    if (!contentEl || typeof ResizeObserver === "undefined") return;

    const observer = new ResizeObserver(() => {
      if (
        (isAgentOutputtingRef.current || pendingInitialScrollRef.current) &&
        shouldAutoScrollRef.current
      ) {
        scrollMessagesToBottom();
      }
    });
    observer.observe(contentEl);
    return () => observer.disconnect();
  }, [activeGoalId, canvasPreviewIndex, hasChatContent, scrollMessagesToBottom]);

  // Auto-advance Canvas Focus when a follow-up prompt produces a new HTML mockup.
  const prevPreviewCountRef = useRef(sessionPreviews.length);
  useEffect(() => {
    const prevCount = prevPreviewCountRef.current;
    prevPreviewCountRef.current = sessionPreviews.length;
    if (canvasPreviewIndex === null) {
      return;
    }
    if (sessionPreviews.length === 0) {
      setCanvasPreviewIndex(null);
    } else if (sessionPreviews.length > prevCount) {
      setCanvasPreviewIndex(sessionPreviews.length - 1);
    } else if (canvasPreviewIndex >= sessionPreviews.length) {
      setCanvasPreviewIndex(sessionPreviews.length - 1);
    }
  }, [sessionPreviews.length, canvasPreviewIndex]);

  const sessionPreviewsRef = useRef(sessionPreviews);
  sessionPreviewsRef.current = sessionPreviews;

  const handleExpandPreview = useCallback((payload: ExpandPreviewPayload) => {
    const list = sessionPreviewsRef.current;
    const targetTrimmed = payload.code.trim();
    const matchIdx = list.findIndex(
      (item) =>
        item.language === payload.language &&
        item.code.trim() === targetTrimmed,
    );
    if (matchIdx !== -1) {
      setAdhocCanvasPreview(null);
      setCanvasPreviewIndex(matchIdx);
    } else {
      setAdhocCanvasPreview({
        id: `adhoc-${Date.now()}`,
        code: payload.code,
        language: payload.language,
        title: payload.title ?? "Preview",
      });
      setCanvasPreviewIndex(null);
    }
  }, []);

  const handleCopyAssistantTurn = useCallback((turnId: string, text: string) => {
    if (navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text);
    }
    setCopiedTurnId(turnId);
    window.setTimeout(() => {
      setCopiedTurnId((prev) => (prev === turnId ? null : prev));
    }, 1800);
  }, []);

  const isMobileStudioViewport = useMediaQuery("(max-width: 1023px)");

  useAndroidBackHandler(
    modePopoverOpen || thinkingPopoverOpen,
    () => {
      setModePopoverOpen(false);
      setThinkingPopoverOpen(false);
    },
    BACK_PRIORITY.POPOVER,
  );

  useAndroidBackHandler(
    mobileRuntimeSheetOpen,
    () => {
      setMobileRuntimeSheetOpen(false);
    },
    BACK_PRIORITY.OVERLAY,
  );

  useAndroidBackHandler(
    Boolean(activeMemoryProjectId),
    () => {
      handleCloseMemoryPane(isMobileStudioViewport);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  useAndroidBackHandler(
    isMobileStudioViewport && !mobileProjectsOpen && !activeMemoryProjectId,
    () => {
      onSetMobileProjectsOpen(true);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  useEffect(() => {
    if (!mobileRuntimeSheetOpen && !modePopoverOpen && !thinkingPopoverOpen) {
      return;
    }
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setMobileRuntimeSheetOpen(false);
        setModePopoverOpen(false);
        setThinkingPopoverOpen(false);
      }
    }
    function handlePointerDown(e: MouseEvent) {
      const target = e.target as Node;
      if (
        (modePopoverOpen || thinkingPopoverOpen) &&
        composerControlsRef.current &&
        !composerControlsRef.current.contains(target)
      ) {
        setModePopoverOpen(false);
        setThinkingPopoverOpen(false);
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    document.addEventListener("mousedown", handlePointerDown);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
      document.removeEventListener("mousedown", handlePointerDown);
    };
  }, [
    mobileRuntimeSheetOpen,
    modePopoverOpen,
    thinkingPopoverOpen,
    composerControlsRef,
  ]);

  const localExternalCount = useMemo(
    () => buildLocalExternalOptions(externalProviders).length,
    [externalProviders],
  );
  const proxiedExternalCount = useMemo(
    () => buildProxiedExternalOptions(fleet.paired_peers).length,
    [fleet.paired_peers],
  );
  const totalExternalCount = localExternalCount + proxiedExternalCount;
  const hasAnyExternalOption = totalExternalCount > 0;
  const hasAnyInferenceRoute =
    inventory.installed.length > 0 || canServeRemotely || hasAnyExternalOption;
  const localMeshCount =
    inventory.installed.length + onlineInferencePeers.length;

  const parsedPeerExternalModel = parsePeerExternalModelId(selectedModelId);
  const parsedExternalModel = parseExternalModelId(selectedModelId);
  const selectedExternalEntry = parsedPeerExternalModel
    ? (() => {
        const peer = fleet.paired_peers.find(
          (p) => p.online && p.node_id === parsedPeerExternalModel.peerNodeId,
        );
        const prov = peer?.shared_external_providers?.find(
          (p) => p.id === parsedPeerExternalModel.providerId,
        );
        const mod = prov?.models.find(
          (m) => m.id === parsedPeerExternalModel.modelId,
        );
        if (!peer || !prov || !mod) return null;
        return {
          kind: "peer_external" as const,
          providerName: prov.name,
          peerDisplayName: peer.display_name,
          modelLabel: mod.label || parsedPeerExternalModel.modelId,
          isUnavailable: mod.available === false,
        };
      })()
    : parsedExternalModel
      ? (() => {
          const prov = externalProviders.find(
            (p) => p.id === parsedExternalModel.providerId && p.enabled,
          );
          if (!prov) return null;
          const mod = prov.models.find(
            (m) => m.id === parsedExternalModel.modelId,
          );
          return {
            kind: "local_external" as const,
            providerName: prov.name,
            peerDisplayName: null as string | null,
            modelLabel: mod?.label || parsedExternalModel.modelId,
            isUnavailable: mod?.available === false,
          };
        })()
      : null;

  const openMobileRuntimeSheet = useCallback(() => {
    const preferExternal =
      isAnyExternalModelId(selectedModelId) ||
      (localMeshCount === 0 && totalExternalCount > 0);
    setMobileRuntimeTab(preferExternal ? "external" : "local_mesh");
    setMobileExternalSearch("");
    setMobileThinkingExpanded(false);
    setMobileRuntimeSheetOpen(true);
  }, [localMeshCount, selectedModelId, totalExternalCount]);

  const selectedPeer = onlineInferencePeers.find(
    (p) => p.node_id === targetNodeId,
  );
  const selectedLocalModel =
    inventory.installed.find((m) => m.model_id === selectedModelId) ??
    inventory.installed[0] ??
    null;

  const isLocalModelWarm =
    sup.state === "ready" &&
    selectedLocalModel != null &&
    sup.loaded_model_id === selectedLocalModel.model_id;

  const showLocalModelControl =
    selectedExternalEntry == null &&
    inventory.installed.length > 0 &&
    (targetNodeId === "local" || targetNodeId === "auto");

  const routeShortLabel = selectedExternalEntry
    ? selectedExternalEntry.modelLabel
    : targetNodeId === "auto"
      ? electedConductor
        ? electedConductor.display_name
        : "Auto"
      : targetNodeId === "local"
        ? status.display_name
        : selectedPeer
          ? selectedPeer.display_name
          : "Auto";

  const routeSubLabel = selectedExternalEntry
    ? selectedExternalEntry.peerDisplayName
      ? `via ${selectedExternalEntry.peerDisplayName}`
      : selectedExternalEntry.providerName
    : showLocalModelControl && selectedLocalModel
      ? selectedLocalModel.display_name
      : null;

  const routeStatusTone: SemanticTone = selectedExternalEntry
    ? selectedExternalEntry.isUnavailable
      ? "amber"
      : "violet"
    : targetNodeId === "local"
      ? sup.state === "ready"
        ? "emerald"
        : "neutral"
      : selectedPeer
        ? "emerald"
        : sup.state === "ready" || canServeRemotely
          ? "emerald"
          : "amber";

  const isMobileHost =
    status.os === "android" ||
    status.platform === "android" ||
    status.android_runtime != null ||
    (typeof navigator !== "undefined" &&
      /Android|iPhone|iPad|iPod/i.test(navigator.userAgent));

  const getComposerHeightBounds = useCallback(() => {
    const baseAutoMax = isMobileHost ? 100 : 140;
    const vh = typeof window !== "undefined" ? window.innerHeight : 820;
    const viewportAutoCap = vh > 0 ? Math.floor(vh * 0.25) : baseAutoMax;
    const autoMax = Math.max(40, Math.min(baseAutoMax, viewportAutoCap));
    const manualMin = 28;
    const manualMax = Math.max(
      autoMax,
      Math.min(480, vh > 0 ? Math.floor(vh * 0.5) : 400),
    );
    return { autoMax, manualMin, manualMax };
  }, [isMobileHost]);

  const syncPromptTextareaHeight = useCallback(() => {
    const el = promptTextareaRef.current;
    if (!el) return;

    const { autoMax, manualMin, manualMax } = getComposerHeightBounds();
    let nextHeight: number;
    let shouldScroll: boolean;

    if (manualComposerHeight !== null) {
      nextHeight = Math.max(manualMin, Math.min(manualMax, manualComposerHeight));
      el.style.height = `${nextHeight}px`;
      shouldScroll = el.scrollHeight > nextHeight + 1;
    } else {
      el.style.height = "auto";
      const scrollH = el.scrollHeight;
      nextHeight = Math.min(scrollH, autoMax);
      el.style.height = `${nextHeight}px`;
      shouldScroll = scrollH > autoMax;
    }

    el.style.overflowY = shouldScroll ? "auto" : "hidden";

    if (
      lastComposerHeightRef.current > 0 &&
      Math.abs(nextHeight - lastComposerHeightRef.current) >= 1 &&
      shouldAutoScrollRef.current
    ) {
      scrollMessagesToBottom();
    }
    lastComposerHeightRef.current = nextHeight;
  }, [
    getComposerHeightBounds,
    manualComposerHeight,
    promptTextareaRef,
    scrollMessagesToBottom,
  ]);

  useLayoutEffect(() => {
    syncPromptTextareaHeight();
  }, [promptInput, syncPromptTextareaHeight]);

  useEffect(() => {
    const el = promptTextareaRef.current;
    if (!el) return;

    lastComposerWidthRef.current = Math.round(el.clientWidth);

    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(() => {
            const nextWidth = Math.round(el.clientWidth);
            if (nextWidth !== lastComposerWidthRef.current) {
              lastComposerWidthRef.current = nextWidth;
              syncPromptTextareaHeight();
            }
          })
        : null;
    observer?.observe(el);

    const handleWindowResize = () => syncPromptTextareaHeight();
    window.addEventListener("resize", handleWindowResize);

    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", handleWindowResize);
    };
  }, [promptTextareaRef, syncPromptTextareaHeight]);

  const handleComposerResizePointerDown = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 && e.pointerType === "mouse") return;
      const el = promptTextareaRef.current;
      if (!el) return;
      e.preventDefault();
      composerResizeStateRef.current = {
        startY: e.clientY,
        startHeight: el.getBoundingClientRect().height,
      };
      setIsResizingComposer(true);
      try {
        e.currentTarget.setPointerCapture(e.pointerId);
      } catch {
        // Ignore if pointer capture is unsupported in this WebView.
      }
    },
    [promptTextareaRef],
  );

  const handleComposerResizePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      const drag = composerResizeStateRef.current;
      if (!drag) return;
      const { manualMin, manualMax } = getComposerHeightBounds();
      const deltaY = drag.startY - e.clientY;
      const nextHeight = Math.round(
        Math.max(manualMin, Math.min(manualMax, drag.startHeight + deltaY)),
      );
      setManualComposerHeight(nextHeight);
    },
    [getComposerHeightBounds],
  );

  const handleComposerResizePointerUp = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (!composerResizeStateRef.current) return;
      composerResizeStateRef.current = null;
      setIsResizingComposer(false);
      try {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) {
          e.currentTarget.releasePointerCapture(e.pointerId);
        }
      } catch {
        // Ignore release errors.
      }
    },
    [],
  );

  const handleComposerResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "Home" || e.key === "0") {
        e.preventDefault();
        setManualComposerHeight(null);
        return;
      }
      if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
      e.preventDefault();
      const el = promptTextareaRef.current;
      const currentHeight =
        manualComposerHeight ??
        (el ? Math.round(el.getBoundingClientRect().height) : 28);
      const { manualMin, manualMax } = getComposerHeightBounds();
      const step = e.key === "ArrowUp" ? 16 : -16;
      setManualComposerHeight(
        Math.max(manualMin, Math.min(manualMax, currentHeight + step)),
      );
    },
    [getComposerHeightBounds, manualComposerHeight, promptTextareaRef],
  );
  const isAndroidWorkspaceActive = isAndroidHostedWorkspace(activeProject);
  const modeDisplayLabel =
    composeMode === "agent"
      ? "Agent"
      : composeMode === "plan"
        ? "Plan"
        : "Chat";

  const modeAccentTextClass =
    composeMode === "agent"
      ? "text-emerald-400"
      : composeMode === "plan"
        ? "text-violet-300"
        : "text-zinc-300";

  const thinkingCaps = useMemo(
    () =>
      resolveModelThinkingCapabilities({
        selectedModelId,
        selectedLocalModel,
        sup,
        externalProviders,
        pairedPeers: fleet.paired_peers,
      }),
    [
      selectedModelId,
      selectedLocalModel,
      sup,
      externalProviders,
      fleet.paired_peers,
    ],
  );

  useEffect(() => {
    if (
      thinkingLevel !== "auto" &&
      !thinkingCaps.options.some((o) => o.id === thinkingLevel)
    ) {
      onSetThinkingLevel("auto");
    }
  }, [thinkingCaps.options, thinkingLevel, onSetThinkingLevel]);

  const selectableThinkingOptions = useMemo(
    () => thinkingCaps.options.filter((o) => o.id !== "auto"),
    [thinkingCaps.options],
  );
  const showThinkingControl = selectableThinkingOptions.length > 1;
  const isBinaryThinkingToggle =
    selectableThinkingOptions.length === 2 &&
    selectableThinkingOptions.some((o) => o.id === "off") &&
    selectableThinkingOptions.some((o) => o.id === "on");

  const thinkingShortLabel = !showThinkingControl
    ? null
    : (THINKING_SHORT_BADGE_LABELS[thinkingLevel] ?? null);

  const mobileStatusSubtitle = (() => {
    const parts: string[] = [];
    const runningSa = subagents.filter((s) => s.status === "running").length;
    const pausedSa = subagents.filter(
      (s) => s.status === "paused_approval",
    ).length;
    if (runningSa > 0 && pausedSa > 0) {
      parts.push(`${runningSa} running · ${pausedSa} paused`);
    } else if (pausedSa > 0) {
      parts.push(`${pausedSa} awaiting approval`);
    } else if (runningSa > 0) {
      parts.push(`${runningSa} subagent${runningSa > 1 ? "s" : ""}`);
    }
    if (isServingRemoteCompute) parts.push("Serving compute");
    if (activeProject) parts.push(activeProject.name);
    if (activeTps != null) {
      parts.push(`${activeTps.toFixed(1)} tok/s`);
    } else if (sup.state === "ready") {
      parts.push(`Warm · ${sup.backend}`);
    } else if (canServeRemotely) {
      parts.push(
        `${onlineInferencePeers.length} LAN peer${onlineInferencePeers.length > 1 ? "s" : ""}`,
      );
    } else if (electedConductor) {
      parts.push(electedConductor.display_name);
    } else {
      parts.push("mTLS 1.3");
    }
    return parts.join(" · ");
  })();

  const activeSessionIndicator = activeSession
    ? sessionStatusIndicator({
        status: activeSession.status,
        isGenerating: Boolean(generatingGoalIds[activeSession.id]),
        hasPendingQuestions: Boolean(pendingQuestionGoalIds[activeSession.id]),
        hasError: Boolean(chatErrorByGoal[activeSession.id]),
        isUnread: Boolean(unreadGoalIds[activeSession.id]),
        hasWorktree: Boolean(activeSession.worktree_path),
      })
    : null;

  const renderProjectTree = (variant: "desktop" | "mobile") => (
    <ProjectTreePanel
      variant={variant}
      status={status}
      fleet={fleet}
      canCreateProjects={canCreateProjects}
      isTauri={isTauri}
      isProjectBusy={isProjectBusy}
      isMeshBusy={isMeshBusy}
      projects={projects}
      expandedProjectIds={expandedProjectIds}
      projectSessionsMap={projectSessionsMap}
      unassignedSessions={unassignedSessions}
      sessions={sessions}
      activeGoalId={activeGoalId}
      activeMemoryProjectId={activeMemoryProjectId}
      memoryCountByProject={memoryCountByProject}
      projectAddMode={projectAddMode}
      manualFolderPath={manualFolderPath}
      generatingGoalIds={generatingGoalIds}
      pendingQuestionGoalIds={pendingQuestionGoalIds}
      unreadGoalIds={unreadGoalIds}
      chatErrorByGoal={chatErrorByGoal}
      onSetProjectAddMode={onSetProjectAddMode}
      onSetManualFolderPath={onSetManualFolderPath}
      onSelectProjectFolder={onSelectProjectFolder}
      onAddManualFolder={onAddManualFolder}
      onRemoveProject={onRemoveProject}
      onToggleProjectExpanded={onToggleProjectExpanded}
      onOpenProjectMemory={(projectId) =>
        openMemoryForProject(projectId, {
          fromMobileTree: variant === "mobile",
        })
      }
      onSelectSession={(sess) => {
        setActiveMemoryProjectId(null);
        onSetActiveGoalId(sess.id);
        if (sess.workspace_id) {
          onSetActiveProjectId(sess.workspace_id);
        }
        if (variant === "mobile") {
          onSetMobileProjectsOpen(false);
        }
      }}
      onCreateSession={(projectId) => {
        setActiveMemoryProjectId(null);
        onCreateSession(projectId);
        if (variant === "mobile") {
          onSetMobileProjectsOpen(false);
        }
      }}
      onDeleteSession={onDeleteSession}
      onClearAllUnread={onClearAllUnread}
      onSyncFleet={onSyncFleet}
      onOpenNetworkSection={() => onSetSection("mesh")}
    />
  );

  const renderUnifiedRuntimePopover = () => (
    <RuntimePopover
      open={routePopoverOpen}
      status={status}
      sup={sup}
      inventory={inventory}
      electedConductor={electedConductor}
      onlineInferencePeers={onlineInferencePeers}
      pairedPeers={fleet.paired_peers}
      targetNodeId={targetNodeId}
      selectedModelId={selectedModelId}
      selectedLocalModel={selectedLocalModel}
      externalProviders={externalProviders}
      isModelBusy={isModelBusy}
      onSetTargetNodeId={onSetTargetNodeId}
      onSetSelectedModelId={onSetSelectedModelId}
      onSetRoutePopoverOpen={onSetRoutePopoverOpen}
      onLoadModel={onLoadModel}
      onOpenModelsSection={() => onSetSection("models")}
      onOpenProvidersSection={() => onSetSection("providers")}
      onOpenMeshSection={() => onSetSection("mesh")}
    />
  );

  return (
    <section className="flex-1 flex flex-col min-h-0">
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        className="sr-only"
      >
        {liveAnnouncement}
      </div>
      <div
        ref={splitContainerRef}
        className={`flex-1 flex min-h-0 overflow-hidden bg-zinc-950 ${
          isResizingRail ? "select-none cursor-col-resize" : ""
        }`}
      >
        {/* Desktop Live Project Tree Rail */}
        {orchestrateRailOpen && (
          <>
            <aside
              style={{ width: `${railWidth}px` }}
              className="hidden lg:flex shrink-0 bg-zinc-900/35 flex-col min-w-0 min-h-0"
            >
              {renderProjectTree("desktop")}
            </aside>
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize projects and threads panel"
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

        {/* Mobile / Tablet Page 1: Full-Screen Live Project Tree */}
        {mobileProjectsOpen && (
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
                    Orchestrate
                  </div>
                  <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                    {projects.length} project{projects.length === 1 ? "" : "s"} ·{" "}
                    {sessions.length} thread{sessions.length === 1 ? "" : "s"}
                  </div>
                </div>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {isDeviceComputing && (
                  <button
                    type="button"
                    onClick={() =>
                      onSetSection(
                        isServingRemoteCompute ? "mesh" : "orchestrate",
                      )
                    }
                    className={`touch-target md:hidden inline-flex items-center gap-1.5 min-h-9 px-2.5 py-1.5 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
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
                )}
                <button
                  type="button"
                  onClick={() => {
                    onCreateSession(activeProject?.id ?? null);
                    onSetMobileProjectsOpen(false);
                  }}
                  className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                  title="New chat"
                >
                  <MessageSquarePlus className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>New</span>
                </button>
              </div>
            </header>

            {renderProjectTree("mobile")}
          </div>
        )}

        {/* Main Conversation Column (Desktop always; Mobile Page 2 when !mobileProjectsOpen) */}
        <div
          className={`${
            mobileProjectsOpen ? "hidden lg:flex" : "flex"
          } flex-1 flex-col min-w-0 min-h-0 bg-zinc-950 ${
            isResizingRail ? "pointer-events-none" : ""
          }`}
        >
          {activeMemoryProject ? (
            <>
              {/* Mobile / Tablet Inline Memory Header */}
              <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
                <button
                  type="button"
                  onClick={() => handleCloseMemoryPane(true)}
                  aria-label="Back to projects"
                  className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
                >
                  <ArrowLeft className="h-5 w-5" aria-hidden="true" />
                </button>

                <div className="flex-1 min-w-0 px-0.5">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <Brain
                      className="h-3.5 w-3.5 text-violet-300 shrink-0"
                      aria-hidden="true"
                    />
                    <span className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                      Memory
                    </span>
                  </div>
                  <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                    {activeMemoryProject.name}
                    {memoryCountByProject[activeMemoryProject.id] != null
                      ? ` · ${memoryCountByProject[activeMemoryProject.id]} note${
                          memoryCountByProject[activeMemoryProject.id] === 1
                            ? ""
                            : "s"
                        }`
                      : ""}
                  </div>
                </div>

                <button
                  type="button"
                  onClick={() => {
                    setActiveMemoryProjectId(null);
                    onCreateSession(activeMemoryProject.id);
                  }}
                  className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                  title={`New chat in ${activeMemoryProject.name}`}
                >
                  <MessageSquarePlus className="h-3.5 w-3.5" aria-hidden="true" />
                  <span>New</span>
                </button>
              </header>

              {/* Desktop Inline Memory Header */}
              <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
                <div className="flex items-center gap-2.5 min-w-0">
                  <button
                    type="button"
                    onClick={onToggleRail}
                    className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center transition shrink-0"
                    title={
                      orchestrateRailOpen
                        ? "Hide threads rail"
                        : "Show threads rail"
                    }
                    aria-label={
                      orchestrateRailOpen
                        ? "Hide threads rail"
                        : "Show threads rail"
                    }
                  >
                    {orchestrateRailOpen ? (
                      <ChevronFirst
                        className="h-3.5 w-3.5"
                        aria-hidden="true"
                      />
                    ) : (
                      <ChevronLast
                        className="h-3.5 w-3.5"
                        aria-hidden="true"
                      />
                    )}
                  </button>

                  <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                    <FolderGit2
                      className="h-3.5 w-3.5 text-violet-400"
                      aria-hidden="true"
                    />
                    <span>{activeMemoryProject.name}</span>
                  </span>
                  <span className="text-zinc-600 text-xs">/</span>
                  <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-zinc-100 truncate">
                    <Brain
                      className="h-3.5 w-3.5 text-violet-300 shrink-0"
                      aria-hidden="true"
                    />
                    <span>Memory</span>
                  </span>
                  {memoryCountByProject[activeMemoryProject.id] != null && (
                    <span className="hex-badge inline-flex items-center font-mono text-[0.6875rem] px-1.5 py-0.5 rounded-md bg-zinc-800/80 text-zinc-400 shrink-0">
                      {memoryCountByProject[activeMemoryProject.id]} file
                      {memoryCountByProject[activeMemoryProject.id] === 1
                        ? ""
                        : "s"}
                    </span>
                  )}
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  <button
                    type="button"
                    onClick={() => handleCloseMemoryPane(false)}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-zinc-700 hover:bg-zinc-800 text-xs font-medium text-zinc-200 transition"
                  >
                    <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
                    Back to thread
                  </button>
                </div>
              </header>

              {/* Inline Full-Pane MemoryWorkspace */}
              <MemoryWorkspace
                key={activeMemoryProject.id}
                ref={memoryWorkspaceRef}
                daemonPort={status.daemon_port}
                workspaceId={activeMemoryProject.id}
                workspaceName={activeMemoryProject.name}
                variant="inline"
                onStatusNotice={handleMemoryStatusNotice}
                onCountChange={handleMemoryCountChange}
                onRequestClose={handleMemoryRequestClose}
                onHandoff={handleMemoryHandoff}
              />
            </>
          ) : (
            <>
          {/* Mobile / Tablet Page 2: Full-Screen Chat Header */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <button
              type="button"
              onClick={() => onSetMobileProjectsOpen(true)}
              aria-label="Back to projects"
              className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
            >
              <ArrowLeft className="h-5 w-5" aria-hidden="true" />
            </button>

            <div className="flex-1 min-w-0 px-0.5">
              <div className="flex items-center gap-1.5 min-w-0">
                <span className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                  {activeSession?.title ??
                    (activeProject ? activeProject.name : "Symphony")}
                </span>
                {activeSessionIndicator && (
                  <span
                    className="inline-flex shrink-0"
                    title={activeSessionIndicator.label}
                    aria-label={activeSessionIndicator.label}
                  >
                    <StatusDot
                      tone={activeSessionIndicator.tone}
                      pulse={activeSessionIndicator.pulse}
                    />
                  </span>
                )}
              </div>
              <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                {mobileStatusSubtitle}
              </div>
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
              {isDeviceComputing && (
                <button
                  type="button"
                  onClick={() =>
                    onSetSection(
                      isServingRemoteCompute ? "mesh" : "orchestrate",
                    )
                  }
                  className={`touch-target md:hidden inline-flex items-center gap-1.5 min-h-9 px-2.5 py-1.5 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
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
              )}
              <button
                type="button"
                onClick={() => onCreateSession(activeProject?.id ?? null)}
                className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                title="New chat"
              >
                <MessageSquarePlus className="h-3.5 w-3.5" aria-hidden="true" />
                <span>New</span>
              </button>
            </div>
          </header>

          {/* Desktop Quiet Title-Only Header */}
          <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0">
              <button
                type="button"
                onClick={onToggleRail}
                className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center transition shrink-0"
                title={
                  orchestrateRailOpen
                    ? "Hide threads rail"
                    : "Show threads rail"
                }
                aria-label={
                  orchestrateRailOpen
                    ? "Hide threads rail"
                    : "Show threads rail"
                }
              >
                {orchestrateRailOpen ? (
                  <ChevronFirst className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronLast className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>

              {activeProject && (
                <>
                  <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                    <FolderGit2 className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                    <span>{activeProject.name}</span>
                  </span>
                  <span className="text-zinc-600 text-xs">/</span>
                </>
              )}

              <span className="text-sm font-semibold text-zinc-100 truncate">
                {activeSession?.title ??
                  (activeProject ? "New Chat" : "Symphony")}
              </span>

              {activeSessionIndicator && (
                <span
                  className="inline-flex shrink-0"
                  title={activeSessionIndicator.label}
                  aria-label={activeSessionIndicator.label}
                >
                  <StatusDot
                    tone={activeSessionIndicator.tone}
                    pulse={activeSessionIndicator.pulse}
                  />
                </span>
              )}
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {(() => {
                const runningSubagents = subagents.filter(
                  (s) => s.status === "running",
                ).length;
                const pausedSubagents = subagents.filter(
                  (s) => s.status === "paused_approval",
                ).length;
                const succeededSubagents = subagents.filter(
                  (s) => s.status === "succeeded",
                ).length;
                if (runningSubagents > 0 || pausedSubagents > 0) {
                  const isPaused = pausedSubagents > 0;
                  const label =
                    runningSubagents > 0 && pausedSubagents > 0
                      ? `${runningSubagents} running · ${pausedSubagents} awaiting approval`
                      : pausedSubagents > 0
                        ? `${pausedSubagents} awaiting approval`
                        : `${runningSubagents} ${runningSubagents === 1 ? "subagent" : "subagents"} running`;
                  return (
                    <span
                      className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-[0.6875rem] font-mono font-medium ${
                        isPaused
                          ? "border-amber-400/40 bg-amber-500/15 text-amber-200"
                          : "border-violet-400/40 bg-violet-500/15 text-violet-200"
                      }`}
                    >
                      <StatusDot
                        tone={isPaused ? "amber" : "violet"}
                        pulse
                      />
                      <span>{label}</span>
                    </span>
                  );
                }
                if (succeededSubagents > 0) {
                  return (
                    <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-emerald-400/35 bg-emerald-500/15 text-emerald-200 text-[0.6875rem] font-mono font-medium">
                      <StatusDot tone="emerald" />
                      <span>
                        {succeededSubagents}{" "}
                        {succeededSubagents === 1 ? "subagent" : "subagents"}{" "}
                        completed
                      </span>
                    </span>
                  );
                }
                return null;
              })()}

              {isServingRemoteCompute && (
                <span className="inline-flex items-center gap-1.5 pl-2.5 pr-1.5 py-1 rounded-full border border-violet-400/40 bg-violet-500/15 text-violet-200 text-xs font-medium">
                  <StatusDot tone="violet" pulse />
                  Serving peer
                  <button
                    type="button"
                    onClick={onTriggerFastYield}
                    className="ml-1 px-1.5 py-0.5 rounded-full bg-rose-500/20 hover:bg-rose-500/35 text-rose-200 text-[0.625rem] font-medium transition"
                    title="Stop serving remote compute on this device"
                  >
                    Stop
                  </button>
                </span>
              )}

              {!orchestrateRailOpen && (
                <button
                  type="button"
                  onClick={() => onCreateSession(activeProject?.id ?? null)}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New
                </button>
              )}
            </div>
          </header>

          {/* Borderless Editorial Messages Stream */}
          {adhocCanvasPreview !== null ? (
            <CanvasFocusPane
              items={[adhocCanvasPreview]}
              activeIndex={0}
              isGenerating={isGenerating}
              onSelectIndex={() => undefined}
              onClose={() => setAdhocCanvasPreview(null)}
            />
          ) : canvasPreviewIndex !== null && sessionPreviews.length > 0 ? (
            <CanvasFocusPane
              items={sessionPreviews}
              activeIndex={canvasPreviewIndex}
              isGenerating={isGenerating}
              onSelectIndex={setCanvasPreviewIndex}
              onClose={() => setCanvasPreviewIndex(null)}
            />
          ) : (
            <div className="relative flex-1 flex min-h-0">
              <TurnDotRail
                turns={userTurns}
                activeIndex={activeUserTurnIndex}
                onJumpToTurn={handleJumpToTurn}
              />
              <div
                key={activeGoalId ?? "__new__"}
                ref={messagesScrollRef}
                onScroll={handleMessagesScroll}
                className={`flex-1 overflow-y-auto min-h-0 py-4 sm:py-6 ${
                  userTurns.length >= 2
                    ? "pl-6 pr-3.5 sm:px-8"
                    : "px-3.5 sm:px-6"
                }`}
              >
              <div className="max-w-3xl mx-auto h-full flex flex-col">
              {timeline.length === 0 &&
              liveStreamBlocks.length === 0 &&
              !isGenerating ? (
                <div className="flex-1 flex flex-col items-center justify-center text-center max-w-md mx-auto py-10 space-y-4">
                  <div className="h-10 w-10 rounded-2xl bg-violet-500/15 border border-violet-400/25 flex items-center justify-center text-violet-300">
                    {projects.length === 0 ? (
                      <FolderGit2 className="h-5 w-5" aria-hidden="true" />
                    ) : (
                      <TerminalSquare className="h-5 w-5" aria-hidden="true" />
                    )}
                  </div>

                  <div className="space-y-1.5">
                    <h3 className="text-base font-semibold tracking-tight text-zinc-100">
                      {activeProject
                        ? activeProject.name
                        : projects.length === 0
                          ? "Get Started with a Project"
                          : "Symphony"}
                    </h3>
                    <p className="text-xs text-zinc-400 leading-relaxed">
                      {projects.length === 0 && canCreateProjects ? (
                        "Select a local folder on this device. Projects and threads sync automatically over mTLS 1.3."
                      ) : projects.length === 0 && !canCreateProjects ? (
                        "Select a folder on this device (Chat & Plan) or pair a desktop or laptop to access full projects over mTLS 1.3."
                      ) : (
                        <>
                          Local-first workspace synced over mTLS 1.3, running on{" "}
                          <span className="text-zinc-200 font-medium">
                            {status.hardware.gpu_name}
                          </span>{" "}
                          or idle LAN peers.
                        </>
                      )}
                    </p>
                  </div>

                  {projects.length === 0 && (
                    <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                      <button
                        type="button"
                        disabled={isProjectBusy}
                        onClick={onSelectProjectFolder}
                        className="inline-flex items-center gap-2 min-h-10 px-4 py-2 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        <FolderOpen className="h-4 w-4" aria-hidden="true" />
                        Select Folder
                      </button>
                    </div>
                  )}

                  {projects.length > 0 && hasAnyInferenceRoute && (
                      <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                        {[
                          `Summarize the architecture of ${activeProject?.name ?? "this project"}`,
                          "Suggest high-impact refactors or tests",
                          "Trace the latest bug or edge case",
                        ].map((suggestion) => (
                          <button
                            key={suggestion}
                            type="button"
                            onClick={() => onSetPromptInput(suggestion)}
                            className="px-3 py-1.5 rounded-full border border-zinc-800 bg-zinc-900/60 hover:border-violet-500/50 hover:text-zinc-100 text-xs text-zinc-300 transition"
                          >
                            {suggestion}
                          </button>
                        ))}
                      </div>
                    )}
                </div>
              ) : (
                <div ref={messagesContentRef} className="space-y-6">
                  {timeline.map((entry, entryIdx) => {
                    if (entry.kind === "user") {
                      const msgAttachments = entry.message.attachments ?? [];
                      return (
                        <div
                          key={entry.id}
                          data-user-turn-id={entry.id}
                          className="flex justify-end scroll-mt-4"
                        >
                          <div className="max-w-[85%] min-w-0 rounded-2xl rounded-br-md border border-violet-400/35 bg-violet-500/15 px-4 py-2.5 text-sm leading-relaxed break-words text-zinc-100 space-y-2">
                            {msgAttachments.length > 0 && (
                              <div className="flex flex-wrap gap-1.5">
                                {msgAttachments.map((att) => (
                                  <PersistedAttachmentChip
                                    key={att.id}
                                    attachment={att}
                                  />
                                ))}
                              </div>
                            )}
                            {entry.message.content && (
                              <MarkdownContent
                                content={entry.message.content}
                                disableThinking
                                preserveLineBreaks
                                className="[&_ol]:space-y-2"
                              />
                            )}
                          </div>
                        </div>
                      );
                    }

                    const senderLabel = entry.sender_node_id
                      ? (nodeDisplayLookup.get(entry.sender_node_id) ??
                        entry.sender_node_id)
                      : sup.loaded_model_name || "Local LLM";
                    const timeLabel = formatShortTime(entry.created_at);
                    const isLastEntry = entryIdx === timeline.length - 1;
                    const sessionRunning =
                      !isGenerating && isAutonomousPipelineActive;

                    const turnMarkdownText = entry.blocks
                      .filter(
                        (b): b is Extract<typeof b, { kind: "text" }> =>
                          b.kind === "text",
                      )
                      .map((b) => b.message.content)
                      .join("\n\n")
                      .trim();

                    const condensedBlocks = condenseTimelineBlocks(entry.blocks);

                    return (
                      <div key={entry.id} className="group flex flex-col gap-2.5">
                        {entry.hasMessageHeader && (
                          <div className="flex items-center gap-2 text-xs text-zinc-400">
                            <span className="h-1.5 w-1.5 rounded-full bg-violet-400 shrink-0" />
                            <span className="font-medium text-zinc-200 truncate">
                              {senderLabel}
                            </span>
                            {entry.sender_role !== "conductor" && (
                              <span className="px-1.5 py-0.5 rounded-md bg-zinc-800 text-[0.625rem] font-mono text-zinc-300 uppercase">
                                {entry.sender_role}
                              </span>
                            )}
                            {timeLabel && (
                              <span className="ml-auto text-[0.6875rem] text-zinc-500 font-mono shrink-0">
                                {timeLabel}
                              </span>
                            )}
                          </div>
                        )}
                        {condensedBlocks.map((block, blockIdx) => {
                          if (block.kind === "session_context") {
                            return (
                              <ActivityPanel
                                key={block.id}
                                items={[
                                  {
                                    kind: "session_context",
                                    id: block.id,
                                    snapshot: block.snapshot,
                                  },
                                ]}
                              />
                            );
                          }
                          if (block.kind === "activity") {
                            const isTrailingLive =
                              isLastEntry &&
                              blockIdx === condensedBlocks.length - 1 &&
                              sessionRunning;
                            return (
                              <ActivityPanel
                                key={block.id}
                                items={block.items}
                                isRunning={isTrailingLive}
                                onCancelSubagent={onCancelSubagent}
                              />
                            );
                          }
                          return (
                            <div
                              key={block.id}
                              className="px-0.5 py-0.5 text-zinc-100 leading-relaxed"
                            >
                              <MarkdownContent
                                content={block.content}
                                disableThinking
                                onExpandPreview={handleExpandPreview}
                              />
                            </div>
                          );
                        })}
                        {(() => {
                          if (!activeGoalId || goalCheckpoints.length === 0) {
                            return null;
                          }
                          const msgIds = new Set(
                            entry.blocks
                              .filter((b) => b.kind === "text")
                              .map((b) => b.message.id),
                          );
                          const turnCps = goalCheckpoints.filter((cp) => {
                            if (cp.turn_message_id) {
                              return msgIds.has(cp.turn_message_id);
                            }
                            return isLastEntry;
                          });
                          if (turnCps.length === 0) return null;
                          const primaryMsgId =
                            turnCps.find((c) => c.turn_message_id)
                              ?.turn_message_id ??
                            Array.from(msgIds)[msgIds.size - 1];
                          const groupScope = primaryMsgId
                            ? ({
                                kind: "turn",
                                goal_id: activeGoalId,
                                turn_message_id: primaryMsgId,
                              } as const)
                            : ({
                                kind: "checkpoint",
                                checkpoint_id: turnCps[0].id,
                              } as const);
                          return (
                            <ChangeCheckpointsPanel
                              daemonPort={status.daemon_port}
                              checkpoints={turnCps}
                              groupUndoScope={groupScope}
                              groupUndoLabel="Undo Turn"
                              variant="orchestrate"
                              onChanged={refreshGoalCheckpoints}
                            />
                          );
                        })()}
                        {turnMarkdownText.length > 0 && (
                          <div className="flex items-center gap-2 pt-0.5 text-[0.6875rem] text-zinc-500 opacity-85 [@media(hover:hover)]:opacity-0 [@media(hover:hover)]:group-hover:opacity-100 [@media(hover:hover)]:focus-within:opacity-100 transition-opacity">
                            <button
                              type="button"
                              onClick={() =>
                                handleCopyAssistantTurn(entry.id, turnMarkdownText)
                              }
                              className="touch-target inline-flex items-center gap-1 px-2.5 py-1 rounded-full hover:bg-zinc-900 hover:text-zinc-200 transition"
                              title="Copy response"
                            >
                              {copiedTurnId === entry.id ? (
                                <>
                                  <Check className="h-3 w-3 text-emerald-400" aria-hidden="true" />
                                  <span className="text-emerald-300">Copied</span>
                                </>
                              ) : (
                                <>
                                  <Copy className="h-3 w-3" aria-hidden="true" />
                                  <span>Copy</span>
                                </>
                              )}
                            </button>
                          </div>
                        )}
                      </div>
                    );
                  })}

                  {isGenerating && (
                    <div className="flex flex-col gap-2.5">
                      <div className="flex items-center gap-2 text-xs text-violet-300">
                        <span className="h-1.5 w-1.5 rounded-full bg-violet-400 animate-pulse shrink-0" />
                        <span className="font-medium">Streaming…</span>
                      </div>
                      {condensedLiveBlocks.length === 0 ? (
                        <div className="px-1 py-0.5 text-sm text-zinc-400">
                          Thinking…
                        </div>
                      ) : (
                        <>
                          {condensedLiveBlocks.map((block, blockIdx) => {
                            const isLastBlock =
                              blockIdx === condensedLiveBlocks.length - 1;
                            if (block.kind === "session_context") {
                              return (
                                <ActivityPanel
                                  key={block.id}
                                  items={[
                                    {
                                      kind: "session_context",
                                      id: block.id,
                                      snapshot: block.snapshot,
                                    },
                                  ]}
                                />
                              );
                            }
                            if (block.kind === "activity") {
                              const hasActiveStep = block.items.some((step) =>
                                step.kind === "thought"
                                  ? step.isStreaming
                                  : step.kind === "tool"
                                    ? step.item.status === "running"
                                    : false,
                              );
                              return (
                                <ActivityPanel
                                  key={block.id}
                                  items={block.items}
                                  isRunning={hasActiveStep || isLastBlock}
                                  onCancelSubagent={onCancelSubagent}
                                />
                              );
                            }
                            return (
                              <div
                                key={block.id}
                                className="px-1 py-0.5 text-zinc-100 leading-relaxed"
                              >
                                <MarkdownContent
                                  content={block.content}
                                  disableThinking
                                  isStreaming={isLastBlock}
                                />
                              </div>
                            );
                          })}
                          {condensedLiveBlocks.every(
                            (b) => b.kind === "session_context",
                          ) && (
                            <div className="px-1 py-0.5 text-sm text-zinc-400">
                              Thinking…
                            </div>
                          )}
                        </>
                      )}
                    </div>
                  )}
                </div>
              )}
              </div>
              </div>
            </div>
          )}

          {/* Quiet Capsule Adaptive Composer */}
          <div className="px-3 pt-2 pb-2.5 safe-bottom border-t border-zinc-800/80 bg-zinc-950/95 sm:border-t-0 sm:bg-transparent sm:px-6 sm:pb-4 sm:pt-1 shrink-0">
            <div className="max-w-3xl mx-auto">
              {pendingClearWorkspaceConfirm && activeProject && (
                <div className="mb-1.5 rounded-xl border border-rose-500/30 bg-zinc-900 overflow-hidden shadow-lg">
                  <InlineConfirm
                    variant="bar"
                    prompt={`Clear all saved workspace memories for ${activeProject.name}?`}
                    confirmLabel="Clear workspace"
                    busy={clearingWorkspaceFromSlash}
                    onConfirm={() => void handleConfirmClearWorkspaceFromSlash()}
                    onCancel={() => setPendingClearWorkspaceConfirm(false)}
                  />
                </div>
              )}
              <SlashCommandMenu
                options={slashOptions}
                selectedIndex={Math.min(
                  slashSelectedIndex,
                  Math.max(0, slashOptions.length - 1),
                )}
                onHover={setSlashSelectedIndex}
                onSelect={handleSelectSlashOption}
              />
            </div>
            {pendingApprovals.length > 0 && (
              <ApprovalQueueCard
                approvals={pendingApprovals}
                busy={resolvingApproval}
                hasRunningSiblingSubagents={subagents.some(
                  (s) => s.status === "running",
                )}
                onResolve={onResolveApproval}
              />
            )}
            {pendingQuestions.length > 0 && !isGenerating && (
              <QuestionQueueCard
                questions={pendingQuestions}
                busy={answeringQuestions}
                onSubmitAnswers={onAnswerQuestions}
                onDismiss={onDismissQuestions}
              />
            )}

            {/* Docked Queued Follow-Up Prompts Rail (above the capsule) */}
            {queuedPrompts.length > 0 && (
              <div className="max-w-3xl mx-auto">
                <div className="mx-3 rounded-t-xl border border-b-0 border-zinc-800/90 bg-zinc-950/85 px-3 py-2 space-y-1.5">
                  <div className="flex items-center justify-between gap-2 text-[0.6875rem]">
                    <div className="flex items-center gap-1.5 text-zinc-400 font-medium">
                      <Clock className="h-3 w-3 text-violet-400" aria-hidden="true" />
                      <span>Queued ({queuedPrompts.length})</span>
                      {!isGenerating && (
                        <span className="text-amber-300/90">· Paused</span>
                      )}
                    </div>
                    <div className="flex items-center gap-2">
                      {!isGenerating && (
                        <button
                          type="button"
                          onClick={onRunNextQueuedPrompt}
                          className="inline-flex items-center gap-1 text-violet-300 hover:text-violet-200 font-medium transition"
                        >
                          <Play className="h-2.5 w-2.5" aria-hidden="true" />
                          Run next
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={onClearQueuedPrompts}
                        className="text-zinc-500 hover:text-zinc-300 transition"
                      >
                        Clear
                      </button>
                    </div>
                  </div>
                  <div className="space-y-1 max-h-28 overflow-y-auto pr-0.5">
                    {queuedPrompts.map((item, idx) => (
                      <div
                        key={item.id}
                        className="group flex items-center gap-2 rounded-lg border border-zinc-800/70 bg-zinc-900/70 px-2 py-1 text-xs"
                      >
                        <span className="text-[0.625rem] font-mono text-zinc-500 shrink-0 w-4 text-right">
                          {idx + 1}.
                        </span>
                        <span
                          title={item.text}
                          className="flex-1 min-w-0 truncate text-zinc-200"
                        >
                          {item.text}
                        </span>
                        {item.composeMode !== "chat" && (
                          <span
                            className={`text-[0.625rem] uppercase tracking-wide font-semibold shrink-0 ${
                              item.composeMode === "agent"
                                ? "text-emerald-400"
                                : "text-violet-400"
                            }`}
                          >
                            {item.composeMode}
                          </span>
                        )}
                        <button
                          type="button"
                          title={
                            isGenerating
                              ? "Stop current response and send now"
                              : "Send this prompt now"
                          }
                          aria-label={
                            isGenerating
                              ? "Stop current response and send queued prompt now"
                              : "Send queued prompt now"
                          }
                          onClick={() => onSendQueuedPromptNow(item.id)}
                          className="touch-target inline-flex items-center justify-center gap-1 h-8 w-8 sm:w-auto sm:px-2.5 rounded-full text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 hover:bg-violet-500/15 transition shrink-0"
                        >
                          <Send className="h-3.5 w-3.5" aria-hidden="true" />
                          <span className="hidden sm:inline">Send now</span>
                        </button>
                        <button
                          type="button"
                          title="Move back to composer to edit"
                          aria-label="Edit queued prompt"
                          onClick={() => onEditQueuedPrompt(item.id)}
                          className="touch-target h-8 w-8 rounded-full flex items-center justify-center text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800 transition shrink-0"
                        >
                          <Pencil className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          title="Remove from queue"
                          aria-label="Remove queued prompt"
                          onClick={() => onRemoveQueuedPrompt(item.id)}
                          className="touch-target h-8 w-8 rounded-full flex items-center justify-center text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition shrink-0"
                        >
                          <X className="h-3.5 w-3.5" aria-hidden="true" />
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              </div>
            )}

            <div
              ref={composerControlsRef}
              onDragOver={handleComposerDragOver}
              onDragLeave={handleComposerDragLeave}
              onDrop={handleComposerDrop}
              className={`group/composer max-w-3xl mx-auto relative px-3 pt-2.5 pb-2 sm:px-3.5 sm:pt-3 sm:pb-2.5 transition ${(pendingQuestions.length > 0 || pendingApprovals.length > 0) && !isGenerating ? "opacity-75 focus-within:opacity-100" : ""}`}
            >
              <div
                aria-hidden="true"
                className={`pointer-events-none absolute inset-0 rounded-[22px] border bg-zinc-900/90 sm:shadow-lg sm:shadow-black/25 group-focus-within/composer:border-violet-500/70 group-focus-within/composer:ring-1 group-focus-within/composer:ring-violet-500/25 transition ${
                  isDraggingFiles || isResizingComposer
                    ? "border-violet-400 ring-2 ring-violet-500/35"
                    : "border-zinc-800/90"
                }`}
              />
              {/* Top-edge manual resize handle */}
              <div
                role="separator"
                aria-orientation="horizontal"
                aria-label="Resize message input"
                tabIndex={0}
                title="Drag to resize · Double-click to reset"
                onPointerDown={handleComposerResizePointerDown}
                onPointerMove={handleComposerResizePointerMove}
                onPointerUp={handleComposerResizePointerUp}
                onPointerCancel={handleComposerResizePointerUp}
                onDoubleClick={() => setManualComposerHeight(null)}
                onKeyDown={handleComposerResizeKeyDown}
                className="group/resize absolute -top-2 left-6 right-6 z-10 h-4 flex items-center justify-center cursor-ns-resize touch-none focus:outline-none"
              >
                <span
                  aria-hidden="true"
                  className={`h-1 w-9 rounded-full transition-colors ${
                    isResizingComposer
                      ? "bg-violet-400"
                      : "bg-zinc-700/70 group-hover/resize:bg-violet-400 group-focus-visible/resize:bg-violet-400"
                  }`}
                />
              </div>
              <div className="relative">
              <input
                ref={fileInputRef}
                type="file"
                multiple
                className="hidden"
                onChange={(e) => {
                  if (e.target.files && e.target.files.length > 0) {
                    void handleFilesSelected(e.target.files);
                  }
                  e.target.value = "";
                }}
              />

              {/* Pending Attachments Strip */}
              {(pendingAttachments.length > 0 || attachmentError) && (
                <div className="mb-1.5 space-y-1.5">
                  {pendingAttachments.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5 px-0.5">
                      {pendingAttachments.map((att) => (
                        <div
                          key={att.localId}
                          className="group relative inline-flex items-center gap-1.5 rounded-xl border border-zinc-700/80 bg-zinc-950/90 px-2 py-1 text-xs text-zinc-200 max-w-[220px]"
                        >
                          {att.kind === "image" && att.previewDataUrl ? (
                            <img
                              src={att.previewDataUrl}
                              alt={att.filename}
                              className="h-7 w-7 rounded-md object-cover shrink-0 border border-zinc-700"
                            />
                          ) : att.kind === "audio" ? (
                            <FileAudio className="h-3.5 w-3.5 text-emerald-300 shrink-0" aria-hidden="true" />
                          ) : (
                            <FileText className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
                          )}
                          <div className="min-w-0 leading-tight">
                            <div className="truncate text-[0.6875rem] font-medium">
                              {att.filename}
                            </div>
                            <div className="text-[0.625rem] text-zinc-500 font-mono">
                              {formatBytes(att.sizeBytes)}
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => onRemoveAttachment(att.localId)}
                            aria-label={`Remove ${att.filename}`}
                            className="touch-target h-7 w-7 rounded-full flex items-center justify-center text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition shrink-0"
                          >
                            <X className="h-3.5 w-3.5" aria-hidden="true" />
                          </button>
                        </div>
                      ))}
                    </div>
                  )}
                  {(attachmentError || hasPendingMediaUnsupported) && (
                    <div
                      id="composer-attachment-alert"
                      role="alert"
                      className="flex items-center gap-1.5 px-2 py-1 rounded-lg bg-amber-500/10 border border-amber-500/25 text-[0.6875rem] text-amber-200"
                    >
                      <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-300" aria-hidden="true" />
                      <span className="truncate">
                        {attachmentError ?? hasPendingMediaUnsupported}
                      </span>
                    </div>
                  )}
                </div>
              )}

              {/* Prompt Textarea */}
              <textarea
                ref={promptTextareaRef}
                rows={1}
                aria-label="Message input"
                aria-describedby={
                  attachmentError || hasPendingMediaUnsupported
                    ? "composer-attachment-alert"
                    : undefined
                }
                value={promptInput}
                onChange={(e) => onSetPromptInput(e.target.value)}
                onPaste={handleComposerPaste}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing) {
                    return;
                  }
                  if (slashOptions.length > 0) {
                    if (e.key === "ArrowDown") {
                      e.preventDefault();
                      setSlashSelectedIndex(
                        (prev) => (prev + 1) % slashOptions.length,
                      );
                      return;
                    }
                    if (e.key === "ArrowUp") {
                      e.preventDefault();
                      setSlashSelectedIndex(
                        (prev) =>
                          (prev - 1 + slashOptions.length) % slashOptions.length,
                      );
                      return;
                    }
                    if (e.key === "Escape") {
                      e.preventDefault();
                      setSlashMenuDismissed(true);
                      return;
                    }
                    if (e.key === "Tab") {
                      e.preventDefault();
                      const chosen =
                        slashOptions[
                          Math.min(slashSelectedIndex, slashOptions.length - 1)
                        ];
                      if (chosen) {
                        onSetPromptInput(chosen.insertText);
                      }
                      return;
                    }
                    if (e.key === "Enter" && !e.shiftKey) {
                      e.preventDefault();
                      const chosen =
                        slashOptions[
                          Math.min(slashSelectedIndex, slashOptions.length - 1)
                        ];
                      if (chosen) {
                        handleSelectSlashOption(chosen);
                      }
                      return;
                    }
                  }
                  if (e.key === "Enter") {
                    const shouldSubmit = isMobileHost
                      ? e.metaKey || e.ctrlKey
                      : !e.shiftKey && !e.altKey;
                    if (shouldSubmit) {
                      e.preventDefault();
                      handleSubmitComposer();
                    }
                  }
                }}
                placeholder={
                  isGenerating
                    ? "Queue a follow-up prompt…"
                    : composeMode === "agent" && activeProject
                      ? `Ask Agent in ${activeProject.name}…`
                      : composeMode === "plan" && activeProject
                        ? `Draft a plan for ${activeProject.name}…`
                        : !hasAnyInferenceRoute
                          ? "Add a model or external provider in Models, or pair a peer in Mesh first…"
                          : selectedExternalEntry
                            ? `Ask ${selectedExternalEntry.modelLabel}${
                                selectedExternalEntry.peerDisplayName
                                  ? ` (via ${selectedExternalEntry.peerDisplayName})`
                                  : ""
                              }…`
                            : inventory.installed.length === 0 && canServeRemotely
                              ? `Ask Symphony${activeProject ? ` about ${activeProject.name}` : ""} (via ${onlineInferencePeers[0].display_name})…`
                              : `Ask Symphony${activeProject ? ` about ${activeProject.name}` : ""}…`
                }
                className="w-full resize-none overflow-y-hidden bg-transparent px-1 py-0.5 text-sm leading-relaxed text-zinc-100 placeholder:text-zinc-500 focus:outline-none"
              />

              {/* Mobile Single-Row Controls (< sm) */}
              <div className="flex sm:hidden items-center justify-between gap-2 pt-1.5">
                {!hasAnyInferenceRoute ? (
                  <div className="flex items-center gap-1.5 min-w-0">
                    <button
                      type="button"
                      onClick={() => onSetSection("models")}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-violet-400/30 bg-violet-500/15 text-violet-200 text-xs font-medium"
                    >
                      <Download className="h-3 w-3" aria-hidden="true" />
                      Get Model
                    </button>
                    <button
                      type="button"
                      onClick={() => onSetSection("mesh")}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-zinc-700 bg-zinc-900 text-zinc-200 text-xs font-medium"
                    >
                      <QrCode className="h-3 w-3" aria-hidden="true" />
                      Pair
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    onClick={openMobileRuntimeSheet}
                    className="inline-flex items-center gap-1.5 min-h-10 px-3 py-2 rounded-full border border-zinc-800/80 bg-zinc-950/80 text-xs text-zinc-200 min-w-0 max-w-[calc(100%-5.75rem)]"
                  >
                    {projects.length > 0 && (
                      <>
                        <span
                          className={`font-semibold shrink-0 ${modeAccentTextClass}`}
                        >
                          {modeDisplayLabel}
                        </span>
                        <span className="text-zinc-600 shrink-0">·</span>
                      </>
                    )}
                    <StatusDot tone={routeStatusTone} />
                    <span className="truncate">{routeShortLabel}</span>
                    {selectedExternalEntry &&
                      !selectedExternalEntry.isUnavailable && (
                        <MetaTag
                          tone={
                            selectedExternalEntry.kind === "peer_external"
                              ? "emerald"
                              : "violet"
                          }
                          mono
                        >
                          {selectedExternalEntry.kind === "peer_external"
                            ? "Proxy"
                            : "API"}
                        </MetaTag>
                      )}
                    {selectedExternalEntry?.isUnavailable && (
                      <span className="px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-300 text-[0.625rem] font-medium shrink-0">
                        Unavailable
                      </span>
                    )}
                    {showLocalModelControl && selectedLocalModel && (
                      <span className="text-zinc-400 font-mono truncate max-w-[85px] shrink-0">
                        · {selectedLocalModel.display_name}
                      </span>
                    )}
                    {thinkingShortLabel && (
                      <span className="text-violet-300 font-medium shrink-0">
                        · {thinkingShortLabel}
                      </span>
                    )}
                    <ChevronDown className="h-3 w-3 text-zinc-400 shrink-0" aria-hidden="true" />
                  </button>
                )}

                {isGenerating ? (
                  <div className="flex items-center gap-2 shrink-0">
                    {promptInput.trim() && (
                      <button
                        type="button"
                        onClick={() => {
                          setManualComposerHeight(null);
                          onSendPrompt();
                        }}
                        aria-label="Queue follow-up message"
                        title="Queue follow-up message"
                        className="h-10 px-3 rounded-full border border-violet-400/35 bg-violet-500/15 hover:bg-violet-500/25 text-violet-200 text-xs font-medium inline-flex items-center gap-1.5 shrink-0 transition"
                      >
                        <Clock className="h-3.5 w-3.5" aria-hidden="true" />
                        Queue
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={onStopGeneration}
                      aria-label="Stop generation"
                      className="h-10 w-10 rounded-full bg-rose-600 hover:bg-rose-500 text-white flex items-center justify-center shrink-0 transition"
                    >
                      <Square className="h-4 w-4" aria-hidden="true" />
                    </button>
                  </div>
                ) : (
                  <div className="flex items-center gap-2 shrink-0">
                    <button
                      type="button"
                      onClick={() => fileInputRef.current?.click()}
                      aria-label="Attach files"
                      title={
                        activeRouteCapabilities.vision
                          ? "Attach text, code, or image files"
                          : "Attach text or code files"
                      }
                      className="h-10 w-10 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
                    >
                      <Paperclip className="h-4 w-4" aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      disabled={!canSendCurrentDraft}
                      onClick={handleSubmitComposer}
                      aria-label="Send message"
                      className="h-10 w-10 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-35 text-white flex items-center justify-center shrink-0 transition"
                    >
                      <ArrowUp className="h-4 w-4" aria-hidden="true" />
                    </button>
                  </div>
                )}
              </div>

              {/* Desktop Quiet Capsule Controls Row (>= sm) */}
              <div className="hidden sm:flex items-center justify-between gap-2 pt-1.5">
                <div className="flex items-center gap-1.5 min-w-0">
                  {/* Compact Mode Pill Dropdown */}
                  {projects.length > 0 && (
                    <div className="relative shrink-0">
                      <button
                        type="button"
                        onClick={() => {
                          setModePopoverOpen((v) => !v);
                          setThinkingPopoverOpen(false);
                          onSetRoutePopoverOpen(false);
                          onSetModelPopoverOpen(false);
                        }}
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-xs font-medium transition ${
                          modePopoverOpen
                            ? "border-violet-400/45 bg-violet-500/15 text-violet-100"
                            : composeMode === "agent"
                              ? "border-emerald-400/30 bg-emerald-500/10 hover:bg-emerald-500/15 text-emerald-200"
                              : composeMode === "plan"
                                ? "border-violet-400/30 bg-violet-500/10 hover:bg-violet-500/15 text-violet-200"
                                : "border-zinc-800 bg-zinc-950/75 hover:border-zinc-700 text-zinc-200"
                        }`}
                      >
                        <StatusDot
                          tone={
                            composeMode === "agent"
                              ? "emerald"
                              : composeMode === "plan"
                                ? "violet"
                                : "neutral"
                          }
                        />
                        <span>{modeDisplayLabel}</span>
                        <ChevronDown className="h-3 w-3 opacity-70" aria-hidden="true" />
                      </button>

                      {modePopoverOpen && (
                        <div className="absolute bottom-full left-0 mb-2 w-56 rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1 z-30 space-y-0.5">
                          {MODE_OPTIONS.map((opt) => {
                            const description =
                              isAndroidWorkspaceActive && opt.id === "agent"
                                ? "Edit folder files (no MCP)"
                                : opt.description;
                            return (
                              <button
                                key={opt.id}
                                type="button"
                                onClick={() => {
                                  onSetComposeMode(opt.id);
                                  setModePopoverOpen(false);
                                }}
                                className={`w-full text-left px-2.5 py-1.5 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                                  composeMode === opt.id
                                    ? "bg-violet-500/15 text-violet-100"
                                    : "hover:bg-zinc-800/80 text-zinc-200"
                                }`}
                              >
                                <div className="min-w-0">
                                  <div className="font-medium">{opt.label}</div>
                                  <div className="text-[0.6875rem] text-zinc-400 truncate">
                                    {description}
                                  </div>
                                </div>
                                {composeMode === opt.id && (
                                  <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
                                )}
                              </button>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  )}

                  {/* Route + Model Pill */}
                  {!hasAnyInferenceRoute ? (
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => onSetSection("models")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-violet-400/30 bg-violet-500/15 text-violet-200 text-xs font-medium hover:bg-violet-500/25 transition"
                      >
                        <Download className="h-3 w-3" aria-hidden="true" />
                        Get Model
                      </button>
                      <button
                        type="button"
                        onClick={() => onSetSection("mesh")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full border border-zinc-700 bg-zinc-900 text-zinc-200 text-xs font-medium hover:bg-zinc-800 transition"
                      >
                        <QrCode className="h-3 w-3" aria-hidden="true" />
                        Pair Peer
                      </button>
                    </div>
                  ) : (
                    <div className="relative min-w-0">
                      <button
                        type="button"
                        onClick={() => {
                          onSetRoutePopoverOpen(!routePopoverOpen);
                          onSetModelPopoverOpen(false);
                          setModePopoverOpen(false);
                          setThinkingPopoverOpen(false);
                        }}
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-xs min-w-0 max-w-full transition ${
                          routePopoverOpen
                            ? "border-violet-400/45 bg-violet-500/15 text-violet-100"
                            : "border-transparent bg-zinc-950/75 hover:border-zinc-800 text-zinc-300 hover:text-zinc-100"
                        }`}
                      >
                        <StatusDot tone={routeStatusTone} />
                        <span className="truncate font-mono">
                          {routeShortLabel}
                        </span>
                        {routeSubLabel && (
                          <span className="text-[0.6875rem] text-zinc-400 truncate hidden md:inline">
                            · {routeSubLabel}
                          </span>
                        )}
                        {selectedExternalEntry &&
                          !selectedExternalEntry.isUnavailable && (
                            <MetaTag
                              tone={
                                selectedExternalEntry.kind === "peer_external"
                                  ? "emerald"
                                  : "violet"
                              }
                              mono
                            >
                              {selectedExternalEntry.kind === "peer_external"
                                ? "Proxy"
                                : "API"}
                            </MetaTag>
                          )}
                        {selectedExternalEntry?.isUnavailable && (
                          <span className="px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-300 text-[0.625rem] font-medium shrink-0">
                            Unavailable
                          </span>
                        )}
                        {showLocalModelControl &&
                          selectedLocalModel &&
                          !isLocalModelWarm && (
                            <span className="text-[0.6875rem] text-amber-300 shrink-0">
                              Cold
                            </span>
                          )}
                        {activeTps != null && (
                          <span className="text-[0.6875rem] font-mono text-emerald-400 shrink-0">
                            · {activeTps.toFixed(1)} t/s
                          </span>
                        )}
                        <ChevronDown className="h-3 w-3 text-zinc-400 shrink-0" aria-hidden="true" />
                      </button>

                      {/* Route + Model Popover */}
                      {renderUnifiedRuntimePopover()}
                    </div>
                  )}

                  {/* Dedicated Thinking Toggle / Selector (hidden if no thinking or only 1 option) */}
                  {showThinkingControl && (
                    <div className="relative shrink-0">
                      <button
                        type="button"
                        onClick={() => {
                          if (isBinaryThinkingToggle) {
                            onSetThinkingLevel(
                              thinkingLevel === "off" ? "on" : "off",
                            );
                            setThinkingPopoverOpen(false);
                            return;
                          }
                          setThinkingPopoverOpen((v) => !v);
                          setModePopoverOpen(false);
                          onSetRoutePopoverOpen(false);
                          onSetModelPopoverOpen(false);
                        }}
                        title={
                          isBinaryThinkingToggle
                            ? thinkingLevel === "off"
                              ? "Enable thinking"
                              : "Disable thinking"
                            : `Thinking: ${THINKING_LEVEL_LABELS[thinkingLevel] ?? thinkingLevel}`
                        }
                        aria-label="Thinking"
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border text-xs font-medium transition ${
                          thinkingPopoverOpen ||
                          (thinkingLevel !== "off" && thinkingLevel !== "auto")
                            ? "border-violet-400/35 bg-violet-500/15 text-violet-200 hover:bg-violet-500/20"
                            : thinkingLevel === "off"
                              ? "border-zinc-800 bg-zinc-950/60 text-zinc-500 hover:text-zinc-300"
                              : "border-transparent bg-zinc-950/75 hover:border-zinc-800 text-zinc-300 hover:text-zinc-100"
                        }`}
                      >
                        <Brain className="h-3 w-3 shrink-0" aria-hidden="true" />
                        <span>
                          {THINKING_LEVEL_LABELS[thinkingLevel] ?? thinkingLevel}
                        </span>
                        {!isBinaryThinkingToggle && (
                          <ChevronDown className="h-3 w-3 opacity-70" aria-hidden="true" />
                        )}
                      </button>

                      {thinkingPopoverOpen && !isBinaryThinkingToggle && (
                        <div className="absolute bottom-full left-0 mb-2 w-44 rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1.5 z-30 space-y-1">
                          <div className="px-2 pt-0.5 pb-1 flex items-center justify-between gap-2">
                            <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                              Thinking
                            </span>
                            {thinkingCaps.unprobed && (
                              <span className="text-[0.625rem] text-zinc-500">
                                Load to detect
                              </span>
                            )}
                          </div>
                          <div className="flex flex-col space-y-0.5">
                            {thinkingCaps.options.map((lvl) => (
                              <button
                                key={lvl.id}
                                type="button"
                                onClick={() => {
                                  onSetThinkingLevel(lvl.id);
                                  setThinkingPopoverOpen(false);
                                }}
                                className={`w-full text-left px-2.5 py-1.5 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                                  thinkingLevel === lvl.id
                                    ? "bg-violet-500/15 text-violet-100 font-medium"
                                    : "hover:bg-zinc-800/80 text-zinc-200"
                                }`}
                              >
                                <span>{lvl.label}</span>
                                {thinkingLevel === lvl.id && (
                                  <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
                                )}
                              </button>
                            ))}
                          </div>
                        </div>
                      )}
                    </div>
                  )}
                </div>

                <div className="flex items-center gap-2 shrink-0">
                  {isGenerating ? (
                    <>
                      {promptInput.trim() && (
                        <button
                          type="button"
                          onClick={() => {
                            setManualComposerHeight(null);
                            onSendPrompt();
                          }}
                          className="h-10 inline-flex items-center gap-1.5 px-3.5 rounded-full border border-violet-400/35 bg-violet-500/15 hover:bg-violet-500/25 text-violet-200 text-xs font-medium transition"
                        >
                          <Clock className="h-3.5 w-3.5" aria-hidden="true" />
                          Queue
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={onStopGeneration}
                        aria-label="Stop generation"
                        title="Stop generation"
                        className="h-10 w-10 rounded-full bg-rose-600 hover:bg-rose-500 text-white flex items-center justify-center transition"
                      >
                        <Square className="h-4 w-4" aria-hidden="true" />
                      </button>
                    </>
                  ) : (
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => fileInputRef.current?.click()}
                        aria-label="Attach files"
                        title={
                          activeRouteCapabilities.audio
                            ? "Attach text, code, image, or audio files (or drag & drop / paste)"
                            : activeRouteCapabilities.vision
                              ? "Attach text, code, or image files (or drag & drop / paste)"
                              : "Attach text or code files (or drag & drop)"
                        }
                        className="h-10 w-10 rounded-full text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/80 flex items-center justify-center transition"
                      >
                        <Paperclip className="h-4 w-4" aria-hidden="true" />
                      </button>
                      <button
                        type="button"
                        disabled={!canSendCurrentDraft}
                        onClick={handleSubmitComposer}
                        aria-label="Send message"
                        title={
                          isMobileHost
                            ? "Send message"
                            : "Send message (Enter · Shift+Enter for newline)"
                        }
                        className="h-10 w-10 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-35 text-white flex items-center justify-center transition"
                      >
                        <ArrowUp className="h-4 w-4" aria-hidden="true" />
                      </button>
                    </div>
                  )}
                </div>
              </div>
              </div>
            </div>
          </div>
            </>
          )}
        </div>
      </div>

      {/* Mobile Unified Runtime Bottom Sheet (< sm) — Option A Tabbed Scope Picker */}
      {mobileRuntimeSheetOpen && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="Model and runtime"
          className="sm:hidden fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex flex-col justify-end"
          onClick={() => setMobileRuntimeSheetOpen(false)}
        >
          <div
            style={
              runtimeSheetDragY > 0
                ? {
                    transform: `translateY(${runtimeSheetDragY}px)`,
                    transition: runtimeSheetDragRef.current
                      ? "none"
                      : "transform 160ms ease",
                  }
                : undefined
            }
            className="rounded-t-3xl border-t border-zinc-800 bg-zinc-900 shadow-2xl flex flex-col max-h-[86dvh] overflow-hidden"
            onClick={(e) => e.stopPropagation()}
          >
            {/* Sticky Sheet Header */}
            <div className="px-4 pt-3 pb-3 border-b border-zinc-800/80 space-y-3 shrink-0">
              <div
                className="touch-none -mx-4 -mt-3 px-4 pt-3 pb-1 cursor-grab active:cursor-grabbing"
                onPointerDown={(e) => {
                  runtimeSheetDragRef.current = {
                    pointerId: e.pointerId,
                    startY: e.clientY,
                  };
                  try {
                    e.currentTarget.setPointerCapture(e.pointerId);
                  } catch {
                    // Ignore if pointer capture is unavailable.
                  }
                }}
                onPointerMove={(e) => {
                  const drag = runtimeSheetDragRef.current;
                  if (!drag || drag.pointerId !== e.pointerId) return;
                  setRuntimeSheetDragY(Math.max(0, e.clientY - drag.startY));
                }}
                onPointerUp={(e) => {
                  const drag = runtimeSheetDragRef.current;
                  if (!drag || drag.pointerId !== e.pointerId) return;
                  const delta = Math.max(0, e.clientY - drag.startY);
                  runtimeSheetDragRef.current = null;
                  setRuntimeSheetDragY(0);
                  if (delta >= 72) {
                    setMobileRuntimeSheetOpen(false);
                  }
                }}
                onPointerCancel={() => {
                  runtimeSheetDragRef.current = null;
                  setRuntimeSheetDragY(0);
                }}
              >
                <div className="w-10 h-1 rounded-full bg-zinc-700 mx-auto" />
              </div>

              <div className="flex items-center justify-between gap-2">
                <span className="text-sm font-semibold text-zinc-100">
                  Model &amp; Runtime
                </span>
                <button
                  type="button"
                  onClick={() => setMobileRuntimeSheetOpen(false)}
                  aria-label="Close model and runtime sheet"
                  className="h-9 w-9 rounded-full border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
                >
                  <X className="h-4 w-4" aria-hidden="true" />
                </button>
              </div>

              {/* Compact Mode + Thinking Bar */}
              {(projects.length > 0 || showThinkingControl) && (
                <div className="space-y-2">
                  <div className="flex items-center gap-2 overflow-x-auto no-scrollbar">
                    {projects.length > 0 && (
                      <div
                        role="radiogroup"
                        aria-label="Execution mode"
                        className="inline-flex items-center rounded-full border border-zinc-800 bg-zinc-950 p-0.5 shrink-0"
                      >
                        {MODE_OPTIONS.map((m) => (
                          <button
                            key={m.id}
                            type="button"
                            role="radio"
                            aria-checked={composeMode === m.id}
                            onClick={() => onSetComposeMode(m.id)}
                            title={
                              isAndroidWorkspaceActive && m.id === "agent"
                                ? "Edit folder files (no MCP)"
                                : m.description
                            }
                            className={`min-h-9 px-3 py-1 rounded-full text-xs transition ${
                              composeMode === m.id
                                ? "bg-violet-500/25 border border-violet-400/35 text-violet-200 font-semibold"
                                : "border border-transparent text-zinc-400 font-medium"
                            }`}
                          >
                            {m.label}
                          </button>
                        ))}
                      </div>
                    )}

                    {showThinkingControl && (
                      <button
                        type="button"
                        onClick={() => {
                          if (isBinaryThinkingToggle) {
                            onSetThinkingLevel(
                              thinkingLevel === "off" ? "on" : "off",
                            );
                          } else {
                            setMobileThinkingExpanded((v) => !v);
                          }
                        }}
                        aria-expanded={
                          isBinaryThinkingToggle
                            ? undefined
                            : mobileThinkingExpanded
                        }
                        className={`inline-flex items-center gap-1.5 min-h-10 px-3 py-1.5 rounded-full border text-xs font-medium shrink-0 transition ${
                          mobileThinkingExpanded ||
                          (thinkingLevel !== "off" && thinkingLevel !== "auto")
                            ? "border-violet-400/35 bg-violet-500/15 text-violet-200"
                            : "border-zinc-800 bg-zinc-950 text-zinc-300"
                        }`}
                      >
                        <Brain className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                        <span>
                          {THINKING_LEVEL_LABELS[thinkingLevel] ?? thinkingLevel}
                        </span>
                        {!isBinaryThinkingToggle && (
                          <ChevronDown
                            className={`h-3 w-3 opacity-70 transition-transform ${
                              mobileThinkingExpanded ? "rotate-180" : ""
                            }`}
                            aria-hidden="true"
                          />
                        )}
                      </button>
                    )}
                  </div>

                  {isAndroidWorkspaceActive && projects.length > 0 && (
                    <p className="text-[0.6875rem] text-zinc-500">
                      Android folders allow file edits in Agent mode (no MCP).
                    </p>
                  )}

                  {showThinkingControl &&
                    !isBinaryThinkingToggle &&
                    mobileThinkingExpanded && (
                      <div className="space-y-1.5 rounded-xl border border-zinc-800 bg-zinc-950/70 p-2">
                        <div className="flex items-center justify-between px-1">
                          <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                            Thinking Effort
                          </span>
                          {thinkingCaps.unprobed && (
                            <span className="text-[0.625rem] text-zinc-500">
                              Load to detect
                            </span>
                          )}
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {thinkingCaps.options.map((lvl) => (
                            <button
                              key={lvl.id}
                              type="button"
                              onClick={() => {
                                onSetThinkingLevel(lvl.id);
                                setMobileThinkingExpanded(false);
                              }}
                              className={`min-h-9 px-3 py-1 rounded-full border text-xs transition ${
                                thinkingLevel === lvl.id
                                  ? "bg-violet-500/25 border-violet-400/35 text-violet-200 font-semibold"
                                  : "border-zinc-800 bg-zinc-900/70 text-zinc-400 font-medium"
                              }`}
                            >
                              {lvl.label}
                            </button>
                          ))}
                        </div>
                      </div>
                    )}
                </div>
              )}

              {/* Option A Segmented Scope Tabs */}
              <RuntimeSelectorTabsHeader
                activeTab={mobileRuntimeTab}
                onChangeTab={setMobileRuntimeTab}
                isExternalSelected={isAnyExternalModelId(selectedModelId)}
                localMeshCount={localMeshCount}
                externalCount={totalExternalCount}
              />
            </div>

            {/* Scrollable Tab Body */}
            <div className="px-4 pt-3 pb-6 safe-bottom overflow-y-auto flex-1 min-h-0">
              <RuntimeSelectorBody
                variant="mobile"
                activeTab={mobileRuntimeTab}
                externalSearch={mobileExternalSearch}
                onSetExternalSearch={setMobileExternalSearch}
                status={status}
                sup={sup}
                inventory={inventory}
                electedConductor={electedConductor}
                onlineInferencePeers={onlineInferencePeers}
                pairedPeers={fleet.paired_peers}
                targetNodeId={targetNodeId}
                selectedModelId={selectedModelId}
                selectedLocalModel={selectedLocalModel}
                externalProviders={externalProviders}
                isModelBusy={isModelBusy}
                onSetTargetNodeId={onSetTargetNodeId}
                onSetSelectedModelId={onSetSelectedModelId}
                onClose={() => setMobileRuntimeSheetOpen(false)}
                onLoadModel={onLoadModel}
                onOpenModelsSection={() => onSetSection("models")}
                onOpenProvidersSection={() => onSetSection("providers")}
                onOpenMeshSection={() => onSetSection("mesh")}
              />
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
