import {
  useCallback,
  useEffect,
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
  Brain,
  Check,
  CheckCircle2,
  ChevronDown,
  Clock,
  Download,
  FileAudio,
  FileText,
  FolderGit2,
  FolderOpen,
  GitBranch,
  Layers,
  Loader2,
  Menu,
  MessageSquare,
  MessageSquarePlus,
  PanelLeftClose,
  PanelLeftOpen,
  Paperclip,
  Pencil,
  Play,
  Plus,
  QrCode,
  Radio,
  RefreshCw,
  Send,
  Square,
  TerminalSquare,
  Trash2,
  X,
} from "lucide-react";
import {
  clearWorkspaceMemories,
  deleteWorkspaceMemory,
  listWorkspaceMemories,
  parseExternalModelId,
  recordErrorLog,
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
} from "../types";
import { formatBytes } from "../api";
import { AddProjectForms } from "./orchestrate/AddProjectForms";
import { StatusDot, type SemanticTone } from "./ui/Badge";
import { useToast } from "./ui/Toast";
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
  THINKING_SHORT_BADGE_LABELS,
  resolveModelThinkingCapabilities,
} from "./orchestrate/RuntimePopover";
import {
  formatRelativeTime,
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
import { ToolCallsPanel } from "./ToolCallsPanel";
import { buildOrchestrateTimeline } from "../orchestrateTimeline";
import { MemoryManagerModal } from "./orchestrate/MemoryManagerModal";
import {
  SlashCommandMenu,
  filterSlashCommands,
  parseSlashCommand,
  type SlashCommandOption,
} from "./orchestrate/SlashCommandMenu";
import { QuestionQueueCard } from "./orchestrate/QuestionQueueCard";
import { ApprovalQueueCard } from "./orchestrate/ApprovalQueueCard";
import { InlineConfirm } from "./ui/InlineConfirm";

export type ProjectAddMode = "none" | "clone" | "manual_folder";
export type OrchestrateComposeMode = "chat" | "plan" | "agent";

const RAIL_WIDTH_STORAGE_KEY = "symphony.orchestrateRailWidth";
const RAIL_DEFAULT_WIDTH = 240;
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
  cloneRepoUrl: string;
  cloneDestDir: string;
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
      | "network"
      | "sharing"
      | "settings",
  ) => void;
  onSetProjectAddMode: (mode: ProjectAddMode) => void;
  onSetCloneRepoUrl: (v: string) => void;
  onSetCloneDestDir: (v: string) => void;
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

  onToggleProjectExpanded: (projectId: string) => void;
  onSelectProjectFolder: () => void;
  onAddManualFolder: (e: FormEvent) => void;
  onBrowseCloneDest: () => void;
  onCloneProjectRepo: (e: FormEvent) => void;
  onRemoveProject: (project: RegisteredWorkspace) => void;
  onCreateSession: (projectId?: string | null) => void;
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
    activeProjectId,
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
    cloneRepoUrl,
    cloneDestDir,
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
    isGenerating,
    generatingGoalIds,
    unreadGoalIds,
    chatErrorByGoal,
    composerControlsRef,
    promptTextareaRef,
    onSetSection,
    onSetProjectAddMode,
    onSetCloneRepoUrl,
    onSetCloneDestDir,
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
    onSelectProjectFolder,
    onAddManualFolder,
    onBrowseCloneDest,
    onCloneProjectRepo,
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
  const [projectMenuOpen, setProjectMenuOpen] = useState(false);
  const [projectFilter, setProjectFilter] = useState<string>("all");
  const [confirmDeleteSessionId, setConfirmDeleteSessionId] = useState<
    string | null
  >(null);
  const [confirmRemoveProjectId, setConfirmRemoveProjectId] = useState<
    string | null
  >(null);
  const [canvasPreviewIndex, setCanvasPreviewIndex] = useState<number | null>(
    null,
  );
  const [memoryModalOpen, setMemoryModalOpen] = useState(false);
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

  const executeSlashCommand = useCallback(
    async (rawInput: string): Promise<boolean> => {
      const parsed = parseSlashCommand(rawInput);
      if (!parsed) return false;

      if (parsed.kind === "error") {
        showSlashNotice("error", parsed.message);
        return true;
      }

      if (parsed.kind === "open_memory") {
        setMemoryModalOpen(true);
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

  const handleSubmitComposer = useCallback(() => {
    setModePopoverOpen(false);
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

  const projectMenuRef = useRef<HTMLDivElement | null>(null);
  const messagesScrollRef = useRef<HTMLDivElement | null>(null);
  const messagesContentRef = useRef<HTMLDivElement | null>(null);
  const shouldAutoScrollRef = useRef(true);
  const lastScrollTopRef = useRef(0);
  const wasOutputtingRef = useRef(false);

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
      return;
    }

    // If the user scrolled upward away from the bottom, stop following output.
    if (currentScrollTop < prevScrollTop - 2) {
      shouldAutoScrollRef.current = false;
      return;
    }

    // If the user scrolled back down near the bottom, resume following output.
    if (distanceFromBottom <= 32 && currentScrollTop >= prevScrollTop) {
      shouldAutoScrollRef.current = true;
    }
  }, []);

  const timeline = useMemo(
    () => buildOrchestrateTimeline(messages, toolInvocations),
    [messages, toolInvocations],
  );

  const sessionPreviews = useMemo<HtmlPreviewItem[]>(() => {
    const items: HtmlPreviewItem[] = [];
    for (const entry of timeline) {
      if (entry.kind === "user") continue;
      for (const block of entry.blocks) {
        if (block.kind === "tools") continue;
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
    setAttachmentError(null);
    setIsDraggingFiles(false);
    setModePopoverOpen(false);
    setMobileRuntimeSheetOpen(false);
    setConfirmDeleteSessionId(null);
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

  const hasChatContent =
    timeline.length > 0 || liveStreamBlocks.length > 0 || isGenerating;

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
      if (isAgentOutputtingRef.current && shouldAutoScrollRef.current) {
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
      setCanvasPreviewIndex(matchIdx);
    } else if (list.length > 0) {
      setCanvasPreviewIndex(list.length - 1);
    }
  }, []);

  // Keep projectFilter synced with available projects and activeProjectId
  useEffect(() => {
    if (projects.length === 0) {
      setProjectFilter("all");
      return;
    }
    if (
      projectFilter !== "all" &&
      !projects.some((p) => p.id === projectFilter)
    ) {
      setProjectFilter(activeProjectId ?? projects[0].id);
    }
  }, [projects, projectFilter, activeProjectId]);

  // Default to active project when first loaded if filter is still "all" and activeProjectId is set
  const initializedFilterRef = useRef(false);
  useEffect(() => {
    if (!initializedFilterRef.current && activeProjectId && projects.length > 0) {
      initializedFilterRef.current = true;
      setProjectFilter(activeProjectId);
    }
  }, [activeProjectId, projects.length]);

  useEffect(() => {
    if (
      !mobileProjectsOpen &&
      !mobileRuntimeSheetOpen &&
      !modePopoverOpen &&
      !projectMenuOpen
    ) {
      return;
    }
    function handleKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        onSetMobileProjectsOpen(false);
        setMobileRuntimeSheetOpen(false);
        setModePopoverOpen(false);
        setProjectMenuOpen(false);
      }
    }
    function handlePointerDown(e: MouseEvent) {
      const target = e.target as Node;
      if (
        modePopoverOpen &&
        composerControlsRef.current &&
        !composerControlsRef.current.contains(target)
      ) {
        setModePopoverOpen(false);
      }
      if (
        projectMenuOpen &&
        projectMenuRef.current &&
        !projectMenuRef.current.contains(target)
      ) {
        setProjectMenuOpen(false);
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    document.addEventListener("mousedown", handlePointerDown);
    return () => {
      document.removeEventListener("keydown", handleKeyDown);
      document.removeEventListener("mousedown", handlePointerDown);
    };
  }, [
    mobileProjectsOpen,
    mobileRuntimeSheetOpen,
    modePopoverOpen,
    projectMenuOpen,
    composerControlsRef,
    onSetMobileProjectsOpen,
  ]);

  const projectNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of projects) {
      map.set(p.id, p.name);
    }
    return map;
  }, [projects]);

  const filteredProject = useMemo(
    () =>
      projectFilter === "all"
        ? null
        : (projects.find((p) => p.id === projectFilter) ?? null),
    [projects, projectFilter],
  );

  const visibleThreads = useMemo(() => {
    if (projectFilter === "all") {
      return sessions;
    }
    return projectSessionsMap.get(projectFilter) ?? [];
  }, [projectFilter, sessions, projectSessionsMap]);

  const parsedExternalModel = parseExternalModelId(selectedModelId);
  const selectedExternalEntry = parsedExternalModel
    ? (() => {
        const prov = externalProviders.find(
          (p) => p.id === parsedExternalModel.providerId && p.enabled,
        );
        if (!prov) return null;
        const mod = prov.models.find(
          (m) => m.id === parsedExternalModel.modelId,
        );
        return {
          provider: prov,
          modelLabel: mod?.label || parsedExternalModel.modelId,
          isUnavailable: mod?.available === false,
        };
      })()
    : null;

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
    inventory.installed.length > 0 &&
    (targetNodeId === "local" || targetNodeId === "auto");

  const routeShortLabel = selectedExternalEntry
    ? `${selectedExternalEntry.provider.name} · ${selectedExternalEntry.modelLabel}`
    : targetNodeId === "auto"
      ? electedConductor
        ? electedConductor.display_name
        : "Auto"
      : targetNodeId === "local"
        ? status.display_name
        : selectedPeer
          ? selectedPeer.display_name
          : "Auto";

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
      }),
    [selectedModelId, selectedLocalModel, sup, externalProviders],
  );

  useEffect(() => {
    if (
      thinkingLevel !== "auto" &&
      !thinkingCaps.options.some((o) => o.id === thinkingLevel)
    ) {
      onSetThinkingLevel("auto");
    }
  }, [thinkingCaps.options, thinkingLevel, onSetThinkingLevel]);

  const thinkingShortLabel =
    thinkingCaps.options.length === 0
      ? null
      : (THINKING_SHORT_BADGE_LABELS[thinkingLevel] ?? null);

  const mobileStatusSubtitle = (() => {
    const parts: string[] = [];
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

  const renderAddProjectForms = () => (
    <AddProjectForms
      canCreateProjects={canCreateProjects}
      projectAddMode={projectAddMode}
      cloneRepoUrl={cloneRepoUrl}
      cloneDestDir={cloneDestDir}
      manualFolderPath={manualFolderPath}
      isProjectBusy={isProjectBusy}
      isTauri={isTauri}
      onSetProjectAddMode={onSetProjectAddMode}
      onSetCloneRepoUrl={onSetCloneRepoUrl}
      onSetCloneDestDir={onSetCloneDestDir}
      onBrowseCloneDest={onBrowseCloneDest}
      onCloneProjectRepo={onCloneProjectRepo}
      onSetManualFolderPath={onSetManualFolderPath}
      onAddManualFolder={onAddManualFolder}
    />
  );

  const renderFlatThreadList = (compactMobile: boolean) => {
    if (projects.length === 0 && unassignedSessions.length === 0) {
      return (
        <div className="rounded-xl border border-dashed border-zinc-800 bg-zinc-950/40 p-4 text-center space-y-3">
          <div className="mx-auto h-9 w-9 rounded-xl bg-violet-500/15 border border-violet-400/25 flex items-center justify-center text-violet-300">
            <FolderGit2 className="h-4 w-4" aria-hidden="true" />
          </div>
          {canCreateProjects ? (
            <>
              <div className="space-y-1">
                <div className="text-xs font-medium text-zinc-200">
                  No projects yet
                </div>
                <p className="text-xs text-zinc-400 leading-relaxed">
                  Select a folder or clone a Git repo to organize chats across
                  your mesh.
                </p>
              </div>
              <div className="space-y-1.5 pt-1">
                <button
                  type="button"
                  disabled={isProjectBusy}
                  onClick={onSelectProjectFolder}
                  className="w-full inline-flex items-center justify-center gap-2 px-3 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  {isProjectBusy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  Select Folder
                </button>
                <button
                  type="button"
                  disabled={isProjectBusy}
                  onClick={() => onSetProjectAddMode("clone")}
                  className="w-full inline-flex items-center justify-center gap-2 px-3 py-2 rounded-xl bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
                >
                  <GitBranch className="h-3.5 w-3.5 text-violet-300" aria-hidden="true" />
                  Clone Repository
                </button>
              </div>
            </>
          ) : (
            <>
              <div className="space-y-1">
                <div className="text-xs font-medium text-zinc-200">
                  No projects yet
                </div>
                <p className="text-xs text-zinc-400 leading-relaxed">
                  Select a folder on this device (Chat &amp; Plan) or pair a
                  desktop.
                </p>
              </div>
              <div className="space-y-1.5 pt-1">
                <button
                  type="button"
                  disabled={isProjectBusy}
                  onClick={onSelectProjectFolder}
                  className="w-full inline-flex items-center justify-center gap-2 px-3 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                >
                  {isProjectBusy ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  ) : (
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                  Select Folder
                </button>
                <button
                  type="button"
                  disabled={isMeshBusy}
                  onClick={() =>
                    fleet.paired_peers.length > 0
                      ? onSyncFleet()
                      : onSetSection("network")
                  }
                  className="w-full inline-flex items-center justify-center gap-1.5 px-3 py-2 rounded-xl bg-zinc-800 hover:bg-zinc-700 text-zinc-100 text-xs font-medium transition"
                >
                {fleet.paired_peers.length > 0 ? (
                  <>
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${isMeshBusy ? "animate-spin" : ""}`}
                    />
                    Sync Network
                  </>
                ) : (
                  <>
                    <QrCode className="h-3.5 w-3.5" aria-hidden="true" />
                    Connect in Network
                  </>
                )}
                </button>
              </div>
            </>
          )}
        </div>
      );
    }

    if (visibleThreads.length === 0) {
      return (
        <div className="px-2 py-6 text-center space-y-2">
          <div className="text-xs text-zinc-500">
            No threads in {filteredProject?.name ?? "this view"} yet
          </div>
          <button
            type="button"
            onClick={() => {
              onCreateSession(filteredProject?.id ?? null);
              if (compactMobile) onSetMobileProjectsOpen(false);
            }}
            className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/50 text-xs text-zinc-200 transition"
          >
            <Plus className="h-3.5 w-3.5 text-violet-300" aria-hidden="true" />
            New chat
          </button>
        </div>
      );
    }

    return (
      <div className="space-y-0.5">
        <div className="px-2 py-1 text-[0.6875rem] font-medium text-zinc-500 flex items-center justify-between">
          <span>Recent Threads</span>
          <span className="font-mono text-[0.625rem]">{visibleThreads.length}</span>
        </div>
        {visibleThreads.map((sess) => {
          const isActive = activeGoalId === sess.id;
          const statusIndicator = sessionStatusIndicator({
            status: sess.status,
            isGenerating: Boolean(generatingGoalIds[sess.id]),
            hasPendingQuestions: Boolean(pendingQuestionGoalIds[sess.id]),
            hasError: Boolean(chatErrorByGoal[sess.id]),
            isUnread: Boolean(unreadGoalIds[sess.id]),
            hasWorktree: Boolean(sess.worktree_path),
          });
          const relTime = formatRelativeTime(sess.updated_at || sess.created_at);
          const projName =
            projectFilter === "all" && sess.workspace_id
              ? projectNameById.get(sess.workspace_id)
              : null;

          return (
            <div
              key={sess.id}
              onClick={() => {
                onSetActiveGoalId(sess.id);
                if (sess.workspace_id) {
                  onSetActiveProjectId(sess.workspace_id);
                }
                if (compactMobile) onSetMobileProjectsOpen(false);
              }}
              className={`group flex items-center justify-between gap-1.5 rounded-xl px-2.5 py-2 text-xs cursor-pointer transition ${
                isActive
                  ? "bg-violet-500/15 text-violet-100 border border-violet-500/30 font-medium"
                  : "text-zinc-300 hover:bg-zinc-800/50 border border-transparent"
              }`}
            >
              <div className="flex items-center gap-2 min-w-0 flex-1">
                {statusIndicator ? (
                  <span
                    className="inline-flex shrink-0"
                    title={statusIndicator.label}
                    aria-label={statusIndicator.label}
                  >
                    <StatusDot
                      tone={statusIndicator.tone}
                      pulse={statusIndicator.pulse}
                    />
                  </span>
                ) : (
                  <MessageSquare className="h-3 w-3 shrink-0 opacity-50" aria-hidden="true" />
                )}
                <div className="min-w-0 flex-1">
                  <div className="truncate leading-snug">{sess.title}</div>
                  {projName && (
                    <div className="text-[0.625rem] text-zinc-500 truncate">
                      {projName}
                    </div>
                  )}
                </div>
              </div>

              {confirmDeleteSessionId === sess.id ? (
                <div
                  className="inline-flex items-center gap-1 shrink-0"
                  onClick={(e) => e.stopPropagation()}
                >
                  <button
                    type="button"
                    onClick={() => {
                      setConfirmDeleteSessionId(null);
                      onDeleteSession(sess.id);
                    }}
                    className="px-1.5 py-0.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white text-[0.625rem] font-medium transition"
                  >
                    Delete
                  </button>
                  <button
                    type="button"
                    onClick={() => setConfirmDeleteSessionId(null)}
                    className="px-1 py-0.5 rounded-md text-zinc-400 hover:text-zinc-200 text-[0.625rem] transition"
                  >
                    Cancel
                  </button>
                </div>
              ) : (
                <div className="flex items-center gap-1 shrink-0">
                  {relTime && (
                    <span
                      className={`text-[0.625rem] font-mono text-zinc-500 ${
                        compactMobile ? "" : "group-hover:hidden"
                      }`}
                    >
                      {relTime}
                    </span>
                  )}
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      setConfirmDeleteSessionId(sess.id);
                    }}
                    className={`${
                      compactMobile
                        ? "text-zinc-500"
                        : "hidden group-hover:inline-flex focus-visible:inline-flex text-zinc-500"
                    } hover:text-rose-400 transition p-0.5 rounded shrink-0`}
                    aria-label={`Delete chat ${sess.title}`}
                    title="Delete chat"
                  >
                    <Trash2 className="h-3 w-3" aria-hidden="true" />
                  </button>
                </div>
              )}
            </div>
          );
        })}
      </div>
    );
  };

  const renderProjectFilterBar = (compactMobile: boolean) => {
    if (projects.length === 0) return null;
    return (
      <div
        ref={compactMobile ? undefined : projectMenuRef}
        className="relative flex items-center gap-1.5"
      >
        <button
          type="button"
          onClick={() => setProjectMenuOpen((v) => !v)}
          className="flex-1 min-w-0 flex items-center justify-between gap-1.5 rounded-xl border border-zinc-800 bg-zinc-950/70 hover:border-zinc-700 px-2.5 py-1.5 text-xs font-medium text-zinc-100 transition"
          title={filteredProject?.root_path ?? "Filter threads by project"}
        >
          <span className="flex items-center gap-1.5 min-w-0">
            {filteredProject ? (
              <FolderGit2 className="h-3.5 w-3.5 text-violet-400 shrink-0" aria-hidden="true" />
            ) : (
              <Layers className="h-3.5 w-3.5 text-zinc-400 shrink-0" aria-hidden="true" />
            )}
            <span className="truncate">
              {filteredProject ? filteredProject.name : "All Projects"}
            </span>
          </span>
          <ChevronDown className="h-3.5 w-3.5 text-zinc-500 shrink-0" aria-hidden="true" />
        </button>

        <button
          type="button"
          onClick={() => {
            onCreateSession(filteredProject?.id ?? activeProject?.id ?? null);
            if (compactMobile) onSetMobileProjectsOpen(false);
          }}
          className="h-8 w-8 rounded-xl bg-violet-600 hover:bg-violet-500 text-white flex items-center justify-center shrink-0 transition"
          aria-label="New chat"
          title={`New chat${filteredProject ? ` in ${filteredProject.name}` : ""}`}
        >
          <Plus className="h-4 w-4" aria-hidden="true" />
        </button>

        {projectMenuOpen && (
          <div className="absolute top-full left-0 right-0 mt-1.5 z-30 rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1.5 space-y-0.5">
            <button
              type="button"
              onClick={() => {
                setProjectFilter("all");
                setProjectMenuOpen(false);
              }}
              className={`w-full flex items-center justify-between gap-2 px-2.5 py-1.5 rounded-lg text-xs transition ${
                projectFilter === "all"
                  ? "bg-violet-500/15 text-violet-100 font-medium"
                  : "text-zinc-300 hover:bg-zinc-800/80"
              }`}
            >
              <span className="flex items-center gap-1.5">
                <Layers className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />
                <span>All Projects</span>
              </span>
              <span className="font-mono text-[0.6875rem] text-zinc-500">
                {sessions.length}
              </span>
            </button>

            <div className="my-1 border-t border-zinc-800/80" />

            <div className="max-h-52 overflow-y-auto space-y-0.5">
              {projects.map((proj) => {
                const count = (projectSessionsMap.get(proj.id) ?? []).length;
                const isSelected = projectFilter === proj.id;
                const isLocalOwner =
                  !proj.owner_node_id || proj.owner_node_id === status.node_id;
                const isOrphanedRemote =
                  !isLocalOwner &&
                  !!proj.owner_node_id &&
                  !fleet.paired_peers.some(
                    (peer) => peer.node_id === proj.owner_node_id,
                  );
                const canRemove = isLocalOwner || isOrphanedRemote;

                return (
                  <div
                    key={proj.id}
                    className={`group flex items-center justify-between gap-1 rounded-lg px-2 py-1.5 text-xs transition ${
                      isSelected
                        ? "bg-violet-500/15 text-violet-100 font-medium"
                        : "text-zinc-300 hover:bg-zinc-800/80"
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => {
                        setProjectFilter(proj.id);
                        onSetActiveProjectId(proj.id);
                        setProjectMenuOpen(false);
                      }}
                      className="flex items-center gap-1.5 min-w-0 flex-1 text-left"
                      title={proj.root_path}
                    >
                      <FolderGit2 className="h-3.5 w-3.5 text-violet-400 shrink-0" aria-hidden="true" />
                      <div className="min-w-0 flex-1">
                        <div className="truncate">{proj.name}</div>
                        {!isLocalOwner && proj.owner_display_name && (
                          <div className="text-[0.625rem] text-zinc-500 truncate">
                            on {proj.owner_display_name}
                          </div>
                        )}
                      </div>
                    </button>

                    <div className="flex items-center gap-1 shrink-0">
                      <span className="font-mono text-[0.6875rem] text-zinc-500 px-0.5">
                        {count}
                      </span>
                      {canRemove &&
                        (confirmRemoveProjectId === proj.id ? (
                          <div
                            className="inline-flex items-center gap-1"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <button
                              type="button"
                              onClick={() => {
                                setConfirmRemoveProjectId(null);
                                setProjectMenuOpen(false);
                                onRemoveProject(proj);
                              }}
                              className="px-1.5 py-0.5 rounded bg-rose-600 hover:bg-rose-500 text-white text-[0.625rem] font-medium"
                            >
                              Remove
                            </button>
                            <button
                              type="button"
                              onClick={() => setConfirmRemoveProjectId(null)}
                              className="px-1 py-0.5 rounded text-zinc-400 hover:text-zinc-200 text-[0.625rem]"
                            >
                              Cancel
                            </button>
                          </div>
                        ) : (
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              setConfirmRemoveProjectId(proj.id);
                            }}
                            className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100 p-0.5 rounded text-zinc-500 hover:text-rose-400 transition"
                            aria-label={`Remove project ${proj.name}`}
                            title={`Remove project ${proj.name}`}
                          >
                            <Trash2 className="h-3 w-3" aria-hidden="true" />
                          </button>
                        ))}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </div>
    );
  };

  const renderUnifiedRuntimePopover = () => (
    <RuntimePopover
      open={routePopoverOpen}
      status={status}
      sup={sup}
      inventory={inventory}
      electedConductor={electedConductor}
      onlineInferencePeers={onlineInferencePeers}
      targetNodeId={targetNodeId}
      selectedModelId={selectedModelId}
      selectedLocalModel={selectedLocalModel}
      externalProviders={externalProviders}
      showLocalModelControl={showLocalModelControl}
      isLocalModelWarm={isLocalModelWarm}
      isModelBusy={isModelBusy}
      thinkingLevel={thinkingLevel}
      onSetTargetNodeId={onSetTargetNodeId}
      onSetSelectedModelId={onSetSelectedModelId}
      onSetThinkingLevel={onSetThinkingLevel}
      onSetRoutePopoverOpen={onSetRoutePopoverOpen}
      onLoadModel={onLoadModel}
      onOpenModelsSection={() => onSetSection("models")}
      onOpenProvidersSection={() => onSetSection("providers")}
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
        {/* Desktop Flat Thread Rail */}
        {orchestrateRailOpen && (
          <>
            <aside
              style={{ width: `${railWidth}px` }}
              className="hidden lg:flex shrink-0 bg-zinc-900/35 p-2.5 flex-col justify-between min-w-0"
            >
            <div className="flex flex-col min-h-0 flex-1 space-y-2.5">
              {renderProjectFilterBar(false)}
              {renderAddProjectForms()}
              <div className="overflow-y-auto pr-0.5 flex-1">
                {renderFlatThreadList(false)}
              </div>
            </div>

            <div className="pt-2.5 mt-2 border-t border-zinc-800/80 space-y-2">
              {canCreateProjects ? (
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={onSelectProjectFolder}
                    className="inline-flex items-center justify-center gap-1.5 px-2 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-xs text-zinc-300 transition disabled:opacity-50"
                    title="Select folder from this device"
                  >
                    <FolderOpen className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />
                    Folder
                  </button>
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={() =>
                      onSetProjectAddMode(
                        projectAddMode === "clone" ? "none" : "clone",
                      )
                    }
                    className={`inline-flex items-center justify-center gap-1.5 px-2 py-1.5 rounded-lg border text-xs transition disabled:opacity-50 ${
                      projectAddMode === "clone"
                        ? "bg-violet-600 border-violet-500 text-white"
                        : "border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-zinc-300"
                    }`}
                    title="Clone a Git repository"
                  >
                    <GitBranch className="h-3.5 w-3.5" aria-hidden="true" />
                    Clone
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={isProjectBusy}
                  onClick={onSelectProjectFolder}
                  className="w-full inline-flex items-center justify-center gap-1.5 px-2 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900/70 hover:border-violet-500/50 hover:text-zinc-100 text-xs text-zinc-300 transition disabled:opacity-50"
                  title="Select a read-only folder on this device (Chat & Plan)"
                >
                  <FolderOpen className="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />
                  Add Folder
                </button>
              )}

              <div className="flex items-center justify-between gap-2 px-1 text-[0.6875rem] text-zinc-500 font-mono">
                <span className="truncate">mTLS Sync</span>
                {status.online_peers_count > 0 ? (
                  <span className="inline-flex items-center gap-1.5 text-emerald-400 shrink-0">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                    {status.online_peers_count} online
                  </span>
                ) : (
                  <span className="text-zinc-500 shrink-0">Local</span>
                )}
              </div>
            </div>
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

        {/* Main Conversation Column */}
        <div
          className={`flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950 ${
            isResizingRail ? "pointer-events-none" : ""
          }`}
        >
          {/* Mobile / Tablet Single-Row Top Bar */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
            <button
              type="button"
              onClick={() => onOpenMobileNav?.()}
              aria-label="Open navigation menu"
              className="md:hidden relative h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
            >
              <Menu className="h-4 w-4" aria-hidden="true" />
              {hasMobileNavActivity && (
                <span className="absolute -top-0.5 -right-0.5 h-2 w-2 rounded-full bg-violet-400 animate-pulse" />
              )}
            </button>

            <button
              type="button"
              onClick={() => onSetMobileProjectsOpen(true)}
              aria-label="Open projects and threads"
              className="hidden md:flex lg:hidden h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 items-center justify-center shrink-0 transition"
            >
              <Menu className="h-4 w-4" aria-hidden="true" />
            </button>

            <button
              type="button"
              onClick={() => onSetMobileProjectsOpen(true)}
              aria-label="Switch project or thread"
              className="flex-1 min-w-0 text-left px-1 py-0.5 rounded-lg hover:bg-zinc-900/60 transition"
            >
              <div className="flex items-center gap-1 min-w-0">
                <span className="text-sm font-semibold text-zinc-100 truncate leading-tight">
                  {activeSession?.title ??
                    (activeProject ? activeProject.name : "Symphony")}
                </span>
                <ChevronDown className="h-3.5 w-3.5 text-zinc-400 shrink-0" aria-hidden="true" />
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
            </button>

            <div className="flex items-center gap-1.5 shrink-0">
              {isDeviceComputing && (
                <button
                  type="button"
                  onClick={() =>
                    onSetSection(
                      isServingRemoteCompute ? "sharing" : "orchestrate",
                    )
                  }
                  className={`md:hidden inline-flex items-center gap-1.5 px-2 py-1 rounded-full border text-[0.6875rem] font-medium shrink-0 transition ${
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
                className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                title="New chat"
              >
                <MessageSquarePlus className="h-3.5 w-3.5" aria-hidden="true" />
                <span>New</span>
              </button>
            </div>
          </header>

          {/* Desktop Quiet Title-Only Header */}
          <header className="hidden lg:flex items-center justify-between gap-3 px-4 py-2.5 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0">
              <button
                type="button"
                onClick={onToggleRail}
                className="p-1.5 rounded-lg border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 transition shrink-0"
                title={
                  orchestrateRailOpen
                    ? "Collapse threads rail"
                    : "Show threads rail"
                }
                aria-label={
                  orchestrateRailOpen
                    ? "Collapse threads rail"
                    : "Show threads rail"
                }
              >
                {orchestrateRailOpen ? (
                  <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <PanelLeftOpen className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>

              {!orchestrateRailOpen && activeProject && (
                <>
                  <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                    <FolderGit2 className="h-3.5 w-3.5 text-violet-400" aria-hidden="true" />
                    <span>{activeProject.name}</span>
                  </span>
                  <span className="text-zinc-600 text-xs">/</span>
                </>
              )}

              <span className="text-sm font-medium text-zinc-100 truncate">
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
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New
                </button>
              )}
            </div>
          </header>

          {/* Borderless Editorial Messages Stream */}
          {canvasPreviewIndex !== null && sessionPreviews.length > 0 ? (
            <CanvasFocusPane
              items={sessionPreviews}
              activeIndex={canvasPreviewIndex}
              isGenerating={isGenerating}
              onSelectIndex={setCanvasPreviewIndex}
              onClose={() => setCanvasPreviewIndex(null)}
            />
          ) : (
            <div
              key={activeGoalId ?? "__new__"}
              ref={messagesScrollRef}
              onScroll={handleMessagesScroll}
              className="flex-1 overflow-y-auto min-h-0 px-3.5 sm:px-6 py-4 sm:py-6"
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
                        "Select a local folder or clone a Git repository on this device. Projects and threads sync automatically over mTLS 1.3."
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
                        className="inline-flex items-center gap-2 px-4 py-2 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                      >
                        <FolderOpen className="h-4 w-4" aria-hidden="true" />
                        Select Folder
                      </button>
                      {canCreateProjects && (
                        <button
                          type="button"
                          disabled={isProjectBusy}
                          onClick={() => onSetProjectAddMode("clone")}
                          className="inline-flex items-center gap-2 px-4 py-2 rounded-xl border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 disabled:opacity-50 text-zinc-100 text-xs font-medium transition"
                        >
                          <GitBranch className="h-4 w-4 text-violet-300" aria-hidden="true" />
                          Clone Repository
                        </button>
                      )}
                    </div>
                  )}

                  {projects.length > 0 &&
                    (inventory.installed.length > 0 || canServeRemotely) && (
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
                        <div key={entry.id} className="flex justify-end">
                          <div className="max-w-[85%] rounded-2xl rounded-br-md px-4 py-2.5 text-sm leading-relaxed whitespace-pre-wrap break-words bg-violet-600 text-white shadow-sm space-y-2">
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
                              <div>{entry.message.content}</div>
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

                    return (
                      <div key={entry.id} className="flex flex-col gap-2.5">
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
                        {entry.blocks.map((block, blockIdx) => {
                          if (block.kind === "tools") {
                            const isTrailingLive =
                              isLastEntry &&
                              blockIdx === entry.blocks.length - 1 &&
                              sessionRunning;
                            return (
                              <ToolCallsPanel
                                key={block.id}
                                items={block.items}
                                isRunning={isTrailingLive}
                              />
                            );
                          }
                          return (
                            <div
                              key={block.id}
                              className="px-1 py-0.5 text-zinc-100 leading-relaxed"
                            >
                              <MarkdownContent
                                content={block.message.content}
                                onExpandPreview={handleExpandPreview}
                              />
                            </div>
                          );
                        })}
                      </div>
                    );
                  })}

                  {isGenerating && (
                    <div className="flex flex-col gap-2.5">
                      <div className="flex items-center gap-2 text-xs text-violet-300">
                        <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                        <span>Streaming…</span>
                      </div>
                      {liveStreamBlocks.length === 0 ? (
                        <div className="px-1 py-0.5 text-sm text-zinc-400">
                          Thinking…
                        </div>
                      ) : (
                        <>
                          {liveStreamBlocks.map((block) => {
                            if (block.kind === "tools") {
                              const hasRunningTool = block.items.some(
                                (t) => t.status === "running",
                              );
                              return (
                                <ToolCallsPanel
                                  key={block.id}
                                  items={block.items}
                                  isRunning={hasRunningTool}
                                />
                              );
                            }
                            return (
                              <div
                                key={block.id}
                                className="px-1 py-0.5 text-zinc-100 leading-relaxed"
                              >
                                <MarkdownContent content={block.content} isStreaming />
                              </div>
                            );
                          })}
                          {(() => {
                            const lastBlock =
                              liveStreamBlocks[liveStreamBlocks.length - 1];
                            if (
                              lastBlock &&
                              lastBlock.kind === "tools" &&
                              !lastBlock.items.some(
                                (t) => t.status === "running",
                              )
                            ) {
                              return (
                                <div className="px-1 py-0.5 text-xs text-zinc-400">
                                  Thinking…
                                </div>
                              );
                            }
                            return null;
                          })()}
                        </>
                      )}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
          )}

          {/* Streamlined Adaptive Composer */}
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
            <div
              ref={composerControlsRef}
              onDragOver={handleComposerDragOver}
              onDragLeave={handleComposerDragLeave}
              onDrop={handleComposerDrop}
              className={`max-w-3xl mx-auto relative rounded-2xl border bg-zinc-900/85 sm:bg-zinc-900 p-2 sm:p-2.5 sm:shadow-lg sm:shadow-black/25 focus-within:border-violet-500/70 focus-within:ring-1 focus-within:ring-violet-500/25 transition ${
                isDraggingFiles
                  ? "border-violet-400 ring-2 ring-violet-500/35"
                  : "border-zinc-800"
              } ${(pendingQuestions.length > 0 || pendingApprovals.length > 0) && !isGenerating ? "opacity-75 focus-within:opacity-100" : ""}`}
            >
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
              {/* Queued Follow-Up Prompts Tray */}
              {queuedPrompts.length > 0 && (
                <div className="mb-1.5 rounded-xl border border-zinc-800/90 bg-zinc-950/75 px-2.5 py-2 space-y-1.5">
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
                          className="inline-flex items-center gap-1 p-1 sm:px-1.5 sm:py-0.5 rounded-md text-[0.6875rem] font-medium text-violet-300 hover:text-violet-200 hover:bg-violet-500/15 transition shrink-0"
                        >
                          <Send className="h-3 w-3" aria-hidden="true" />
                          <span className="hidden sm:inline">Send now</span>
                        </button>
                        <button
                          type="button"
                          title="Move back to composer to edit"
                          aria-label="Edit queued prompt"
                          onClick={() => onEditQueuedPrompt(item.id)}
                          className="p-0.5 rounded text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800 transition shrink-0"
                        >
                          <Pencil className="h-3 w-3" aria-hidden="true" />
                        </button>
                        <button
                          type="button"
                          title="Remove from queue"
                          aria-label="Remove queued prompt"
                          onClick={() => onRemoveQueuedPrompt(item.id)}
                          className="p-0.5 rounded text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition shrink-0"
                        >
                          <X className="h-3 w-3" aria-hidden="true" />
                        </button>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {/* Pending Attachments Strip */}
              {(pendingAttachments.length > 0 || attachmentError) && (
                <div className="mb-1.5 space-y-1.5">
                  {pendingAttachments.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5 px-1">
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
                            className="p-0.5 rounded-md text-zinc-500 hover:text-rose-300 hover:bg-zinc-800 transition shrink-0"
                          >
                            <X className="h-3 w-3" aria-hidden="true" />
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
                rows={2}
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
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    handleSubmitComposer();
                  }
                }}
                placeholder={
                  isGenerating
                    ? "Queue a follow-up prompt (Enter to queue)…"
                    : composeMode === "agent" && activeProject
                      ? `Ask Agent in ${activeProject.name}…`
                      : composeMode === "plan" && activeProject
                        ? `Draft a plan for ${activeProject.name}…`
                        : inventory.installed.length === 0 && !canServeRemotely
                          ? "Install a GGUF model in Models or pair a peer in Network first…"
                          : inventory.installed.length === 0 && canServeRemotely
                            ? `Ask Symphony${activeProject ? ` about ${activeProject.name}` : ""} (via ${onlineInferencePeers[0].display_name})…`
                            : `Ask Symphony${activeProject ? ` about ${activeProject.name}` : ""}…`
                }
                className="w-full resize-none bg-transparent px-2 py-1 text-sm text-zinc-100 placeholder:text-zinc-500 focus:outline-none"
              />

              {/* Mobile Single-Row Controls (< sm) */}
              <div className="flex sm:hidden items-center justify-between gap-2 pt-1.5 mt-1 border-t border-zinc-800/70">
                {inventory.installed.length === 0 && !canServeRemotely ? (
                  <div className="flex items-center gap-1.5 min-w-0">
                    <button
                      type="button"
                      onClick={() => onSetSection("models")}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-violet-400/30 bg-violet-500/15 text-violet-200 text-xs font-medium"
                    >
                      <Download className="h-3 w-3" aria-hidden="true" />
                      Get Model
                    </button>
                    <button
                      type="button"
                      onClick={() => onSetSection("network")}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 text-zinc-200 text-xs font-medium"
                    >
                      <QrCode className="h-3 w-3" aria-hidden="true" />
                      Pair
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    onClick={() => setMobileRuntimeSheetOpen(true)}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-xl border border-zinc-800 bg-zinc-950/90 text-xs text-zinc-200 min-w-0 max-w-[calc(100%-3.25rem)]"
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
                  <div className="flex items-center gap-1.5 shrink-0">
                    {promptInput.trim() && (
                      <button
                        type="button"
                        onClick={onSendPrompt}
                        aria-label="Queue follow-up message"
                        title="Queue follow-up message"
                        className="h-8 px-2.5 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium inline-flex items-center gap-1 shrink-0 transition"
                      >
                        <Clock className="h-3.5 w-3.5" aria-hidden="true" />
                        Queue
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={onStopGeneration}
                      aria-label="Stop generation"
                      className="h-8 w-8 rounded-xl bg-rose-600 hover:bg-rose-500 text-white flex items-center justify-center shrink-0 transition"
                    >
                      <Square className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                ) : (
                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      type="button"
                      onClick={() => setMemoryModalOpen(true)}
                      aria-label="Manage memory"
                      title="Manage workspace memory (/memory)"
                      className="h-8 w-8 rounded-xl border border-zinc-800 bg-zinc-950/80 hover:border-zinc-700 text-zinc-300 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
                    >
                      <Brain className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      onClick={() => fileInputRef.current?.click()}
                      aria-label="Attach files"
                      title={
                        activeRouteCapabilities.vision
                          ? "Attach text, code, or image files"
                          : "Attach text or code files"
                      }
                      className="h-8 w-8 rounded-xl border border-zinc-800 bg-zinc-950/80 hover:border-zinc-700 text-zinc-300 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
                    >
                      <Paperclip className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      disabled={!canSendCurrentDraft}
                      onClick={handleSubmitComposer}
                      aria-label="Send message"
                      className="h-8 w-8 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white flex items-center justify-center shrink-0 transition"
                    >
                      <Send className="h-3.5 w-3.5" aria-hidden="true" />
                    </button>
                  </div>
                )}
              </div>

              {/* Desktop Streamlined 2-Zone Controls Row (>= sm) */}
              <div className="hidden sm:flex items-center justify-between gap-2 pt-2 mt-1 border-t border-zinc-800/80">
                <div className="flex items-center gap-1.5 min-w-0">
                  {/* Compact Mode Dropdown */}
                  {projects.length > 0 && (
                    <div className="relative shrink-0">
                      <button
                        type="button"
                        onClick={() => {
                          setModePopoverOpen((v) => !v);
                          onSetRoutePopoverOpen(false);
                          onSetModelPopoverOpen(false);
                        }}
                        className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border text-xs font-medium transition ${
                          modePopoverOpen
                            ? "border-violet-500/60 bg-violet-500/15 text-violet-100"
                            : "border-zinc-800 bg-zinc-950/70 hover:border-zinc-700 text-zinc-200"
                        }`}
                      >
                        <span className={modeAccentTextClass}>
                          {modeDisplayLabel}
                        </span>
                        <ChevronDown className="h-3 w-3 text-zinc-400" aria-hidden="true" />
                      </button>

                      {modePopoverOpen && (
                        <div className="absolute bottom-full left-0 mb-2 w-56 rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1 z-30 space-y-0.5">
                          {MODE_OPTIONS.map((opt) => {
                            const disabled =
                              isAndroidWorkspaceActive && opt.id === "agent";
                            return (
                              <button
                                key={opt.id}
                                type="button"
                                disabled={disabled}
                                onClick={() => {
                                  if (disabled) return;
                                  onSetComposeMode(opt.id);
                                  setModePopoverOpen(false);
                                }}
                                className={`w-full text-left px-2.5 py-1.5 rounded-lg text-xs flex items-center justify-between gap-2 transition ${
                                  disabled
                                    ? "opacity-50 cursor-not-allowed text-zinc-500"
                                    : composeMode === opt.id
                                      ? "bg-violet-500/15 text-violet-100"
                                      : "hover:bg-zinc-800/80 text-zinc-200"
                                }`}
                              >
                                <div className="min-w-0">
                                  <div className="font-medium">{opt.label}</div>
                                  <div className="text-[0.6875rem] text-zinc-400 truncate">
                                    {disabled
                                      ? "Unavailable for Android folders"
                                      : opt.description}
                                  </div>
                                </div>
                                {composeMode === opt.id && !disabled && (
                                  <Check className="h-3.5 w-3.5 text-violet-300 shrink-0" aria-hidden="true" />
                                )}
                              </button>
                            );
                          })}
                        </div>
                      )}
                    </div>
                  )}

                  {/* Single Unified Runtime Chip (Node + Model + Thinking + Live tok/s) */}
                  {inventory.installed.length === 0 && !canServeRemotely ? (
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => onSetSection("models")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-violet-400/30 bg-violet-500/15 text-violet-200 text-xs font-medium hover:bg-violet-500/25 transition"
                      >
                        <Download className="h-3 w-3" aria-hidden="true" />
                        Get Model
                      </button>
                      <button
                        type="button"
                        onClick={() => onSetSection("network")}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-zinc-700 bg-zinc-900 text-zinc-200 text-xs font-medium hover:bg-zinc-800 transition"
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
                        }}
                        className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border text-xs min-w-0 max-w-full transition ${
                          routePopoverOpen
                            ? "border-violet-500/60 bg-violet-500/15 text-violet-100"
                            : "border-zinc-800 bg-zinc-950/70 hover:border-zinc-700 text-zinc-300 hover:text-zinc-100"
                        }`}
                      >
                        <StatusDot tone={routeStatusTone} />
                        <span className="truncate font-mono">
                          {routeShortLabel}
                          {showLocalModelControl && selectedLocalModel
                            ? ` · ${selectedLocalModel.display_name}`
                            : ""}
                        </span>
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
                        {thinkingShortLabel && (
                          <span className="text-[0.6875rem] text-violet-300 shrink-0">
                            · {thinkingShortLabel}
                          </span>
                        )}
                        {activeTps != null && (
                          <span className="text-[0.6875rem] font-mono text-emerald-400 shrink-0">
                            · {activeTps.toFixed(1)} t/s
                          </span>
                        )}
                        <ChevronDown className="h-3 w-3 text-zinc-400 shrink-0" aria-hidden="true" />
                      </button>

                      {/* Unified Desktop Runtime Popover (Route + Model + Thinking) */}
                      {renderUnifiedRuntimePopover()}
                    </div>
                  )}
                </div>

                <div className="flex items-center gap-1.5 shrink-0">
                  {isGenerating ? (
                    <>
                      {promptInput.trim() && (
                        <button
                          type="button"
                          onClick={onSendPrompt}
                          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium transition"
                        >
                          <Clock className="h-3.5 w-3.5" aria-hidden="true" />
                          Queue
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={onStopGeneration}
                        className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-xl bg-rose-600 hover:bg-rose-500 text-white text-xs font-medium transition"
                      >
                        <Square className="h-3.5 w-3.5" aria-hidden="true" />
                        Stop
                      </button>
                    </>
                  ) : (
                    <div className="flex items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => setMemoryModalOpen(true)}
                        aria-label="Manage memory"
                        title="Manage workspace memory (/memory)"
                        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-xl border border-zinc-800 bg-zinc-950/70 hover:border-zinc-700 text-zinc-300 hover:text-zinc-100 text-xs font-medium transition"
                      >
                        <Brain className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>Memory</span>
                      </button>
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
                        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-xl border border-zinc-800 bg-zinc-950/70 hover:border-zinc-700 text-zinc-300 hover:text-zinc-100 text-xs font-medium transition"
                      >
                        <Paperclip className="h-3.5 w-3.5" aria-hidden="true" />
                        <span>Attach</span>
                      </button>
                      <button
                        type="button"
                        disabled={!canSendCurrentDraft}
                        onClick={handleSubmitComposer}
                        className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-40 text-white text-xs font-medium transition"
                      >
                        <Send className="h-3.5 w-3.5" aria-hidden="true" />
                        Send
                      </button>
                    </div>
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* Mobile / Tablet Left Slide-Over Flat Threads Drawer */}
      {mobileProjectsOpen && (
        <div
          className="lg:hidden fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex"
          onClick={() => onSetMobileProjectsOpen(false)}
        >
          <aside
            className="w-[84%] max-w-[320px] h-full bg-zinc-900 border-r border-zinc-800 flex flex-col justify-between p-4 safe-top safe-bottom shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex flex-col min-h-0 flex-1 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2.5 min-w-0">
                  <div className="h-8 w-8 rounded-xl bg-violet-500/20 border border-violet-400/30 flex items-center justify-center text-violet-300 shrink-0">
                    <Radio className="h-4 w-4" aria-hidden="true" />
                  </div>
                  <div className="min-w-0">
                    <div className="text-sm font-semibold text-zinc-100 leading-tight truncate">
                      Threads
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 truncate">
                      mTLS Sync · {sessions.length} thread
                      {sessions.length === 1 ? "" : "s"}
                    </div>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => onSetMobileProjectsOpen(false)}
                  aria-label="Close threads drawer"
                  className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
                >
                  <X className="h-4 w-4" aria-hidden="true" />
                </button>
              </div>

              {renderProjectFilterBar(true)}
              {renderAddProjectForms()}

              <div className="overflow-y-auto flex-1 pr-0.5">
                {renderFlatThreadList(true)}
              </div>
            </div>

            <div className="pt-3 mt-2 border-t border-zinc-800/80 space-y-2.5">
              {canCreateProjects ? (
                <div className="grid grid-cols-2 gap-1.5">
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={onSelectProjectFolder}
                    className="inline-flex items-center justify-center gap-1.5 px-2.5 py-2 rounded-xl border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/50 text-xs font-medium text-zinc-200 disabled:opacity-50 transition"
                  >
                    <FolderOpen className="h-3.5 w-3.5 text-violet-300" aria-hidden="true" />
                    Folder
                  </button>
                  <button
                    type="button"
                    disabled={isProjectBusy}
                    onClick={() =>
                      onSetProjectAddMode(
                        projectAddMode === "clone" ? "none" : "clone",
                      )
                    }
                    className={`inline-flex items-center justify-center gap-1.5 px-2.5 py-2 rounded-xl border text-xs font-medium disabled:opacity-50 transition ${
                      projectAddMode === "clone"
                        ? "bg-violet-600 border-violet-500 text-white"
                        : "border-zinc-800 bg-zinc-900/80 hover:border-violet-500/50 text-zinc-200"
                    }`}
                  >
                    <GitBranch className="h-3.5 w-3.5 text-violet-300" aria-hidden="true" />
                    Clone Repo
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={isProjectBusy}
                  onClick={onSelectProjectFolder}
                  className="w-full inline-flex items-center justify-center gap-1.5 px-2.5 py-2 rounded-xl border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/50 text-xs font-medium text-zinc-200 disabled:opacity-50 transition"
                >
                  <FolderOpen className="h-3.5 w-3.5 text-violet-300" aria-hidden="true" />
                  Add Folder
                </button>
              )}

              <div className="flex items-center justify-between gap-2">
                {status.online_peers_count > 0 ? (
                  <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full bg-emerald-500/15 text-emerald-300 text-[0.6875rem] font-mono">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-400" />
                    {status.online_peers_count} LAN peer
                    {status.online_peers_count > 1 ? "s" : ""}
                  </span>
                ) : (
                  <span className="text-[0.6875rem] font-mono text-zinc-500">
                    Local Mesh
                  </span>
                )}

                {onOpenMobileNav && (
                  <button
                    type="button"
                    onClick={() => {
                      onSetMobileProjectsOpen(false);
                      onOpenMobileNav();
                    }}
                    className="md:hidden inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-zinc-800 bg-zinc-900 text-xs text-violet-300 hover:text-violet-200 transition"
                  >
                    All Menus →
                  </button>
                )}
              </div>
            </div>
          </aside>
        </div>
      )}

      {/* Mobile Unified Runtime Bottom Sheet (< sm) */}
      {mobileRuntimeSheetOpen && (
        <div
          className="sm:hidden fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex flex-col justify-end"
          onClick={() => setMobileRuntimeSheetOpen(false)}
        >
          <div
            className="rounded-t-3xl border-t border-zinc-800 bg-zinc-900 px-4 pt-3 pb-6 safe-bottom shadow-2xl space-y-4 max-h-[85dvh] overflow-y-auto"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="w-10 h-1 rounded-full bg-zinc-700 mx-auto" />

            <div className="flex items-center justify-between">
              <span className="text-sm font-semibold text-zinc-100">
                Runtime &amp; Routing
              </span>
              <button
                type="button"
                onClick={() => setMobileRuntimeSheetOpen(false)}
                aria-label="Close runtime and routing sheet"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            {projects.length > 0 && (
              <div className="space-y-1.5">
                <div className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                  Execution Mode
                </div>
                <div className="grid grid-cols-3 gap-1.5">
                  {MODE_OPTIONS.map((m) => {
                    const disabled =
                      isAndroidWorkspaceActive && m.id === "agent";
                    return (
                      <button
                        key={m.id}
                        type="button"
                        disabled={disabled}
                        onClick={() => {
                          if (!disabled) onSetComposeMode(m.id);
                        }}
                        title={
                          disabled
                            ? "Unavailable for Android folders (Chat & Plan only)"
                            : m.description
                        }
                        className={`py-2 rounded-xl border text-xs font-medium transition ${
                          disabled
                            ? "border-zinc-800/60 bg-zinc-950/30 text-zinc-600 cursor-not-allowed"
                            : composeMode === m.id
                              ? "bg-violet-500/25 border-violet-400/35 text-violet-200 font-semibold"
                              : "border-zinc-800 bg-zinc-950/60 text-zinc-400"
                        }`}
                      >
                        {m.label}
                      </button>
                    );
                  })}
                </div>
                {isAndroidWorkspaceActive && (
                  <p className="text-[0.6875rem] text-zinc-500">
                    Android folders support Chat &amp; Plan (read-only) modes.
                  </p>
                )}
              </div>
            )}

            {thinkingCaps.options.length > 0 && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                    Thinking
                  </span>
                  {thinkingCaps.unprobed && (
                    <span className="text-[0.625rem] text-zinc-500">
                      Load to detect
                    </span>
                  )}
                </div>
                <div
                  className={`grid gap-1 ${
                    thinkingCaps.options.length <= 3
                      ? "grid-cols-3"
                      : thinkingCaps.options.length === 4
                        ? "grid-cols-4"
                        : thinkingCaps.options.length === 5
                          ? "grid-cols-5"
                          : "grid-cols-4"
                  }`}
                >
                  {thinkingCaps.options.map((lvl) => (
                    <button
                      key={lvl.id}
                      type="button"
                      onClick={() => onSetThinkingLevel(lvl.id)}
                      className={`py-2 rounded-xl border text-xs font-medium transition ${
                        thinkingLevel === lvl.id
                          ? "bg-violet-500/25 border-violet-400/35 text-violet-200 font-semibold"
                          : "border-zinc-800 bg-zinc-950/60 text-zinc-400"
                      }`}
                    >
                      {lvl.label}
                    </button>
                  ))}
                </div>
              </div>
            )}

            <div className="space-y-1.5">
              <div className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                Route Execution To
              </div>
              <div className="space-y-1">
                <button
                  type="button"
                  onClick={() => onSetTargetNodeId("auto")}
                  className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                    targetNodeId === "auto"
                      ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                      : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium flex items-center gap-1.5">
                      <StatusDot tone="emerald" />
                      <span>Auto (Best Node)</span>
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 truncate">
                      {electedConductor
                        ? `Conductor: ${electedConductor.display_name}`
                        : "Local or fastest idle LAN peer"}
                    </div>
                  </div>
                  {targetNodeId === "auto" && (
                    <Check className="h-4 w-4 text-violet-300 shrink-0" aria-hidden="true" />
                  )}
                </button>

                <button
                  type="button"
                  onClick={() => onSetTargetNodeId("local")}
                  className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                    targetNodeId === "local"
                      ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                      : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                  }`}
                >
                  <div className="min-w-0">
                    <div className="font-medium flex items-center gap-1.5">
                      <StatusDot
                        tone={sup.state === "ready" ? "emerald" : "neutral"}
                        className={sup.state === "ready" ? "" : "text-zinc-500"}
                      />
                      <span className="truncate">
                        {status.display_name} (Local)
                      </span>
                    </div>
                    <div className="text-[0.6875rem] text-zinc-400 truncate">
                      {sup.loaded_model_name ||
                        selectedLocalModel?.display_name ||
                        "No local model loaded"}
                    </div>
                  </div>
                  {targetNodeId === "local" && (
                    <Check className="h-4 w-4 text-violet-300 shrink-0" aria-hidden="true" />
                  )}
                </button>

                {onlineInferencePeers.map((peer) => (
                  <button
                    key={peer.node_id}
                    type="button"
                    onClick={() => onSetTargetNodeId(peer.node_id)}
                    className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                      targetNodeId === peer.node_id
                        ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                        : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="font-medium flex items-center gap-1.5">
                        <StatusDot tone="emerald" />
                        <span className="truncate">{peer.display_name}</span>
                      </div>
                      <div className="text-[0.6875rem] text-zinc-400 truncate font-mono">
                        {peer.manifest?.compute.loaded_model || "LAN Peer"}
                        {peer.manifest?.compute.bench_tok_per_sec
                          ? ` · ${peer.manifest.compute.bench_tok_per_sec.toFixed(0)} t/s`
                          : ""}
                      </div>
                    </div>
                    {targetNodeId === peer.node_id && (
                      <Check className="h-4 w-4 text-violet-300 shrink-0" aria-hidden="true" />
                    )}
                  </button>
                ))}
              </div>
            </div>

            {showLocalModelControl && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between">
                  <span className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-400">
                    Local Model
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      setMobileRuntimeSheetOpen(false);
                      onSetSection("models");
                    }}
                    className="text-xs text-violet-300 hover:text-violet-200"
                  >
                    Manage →
                  </button>
                </div>

                <div className="space-y-1">
                  {inventory.installed.map((m) => {
                    const isSelected =
                      m.model_id === selectedLocalModel?.model_id;
                    const isWarm =
                      sup.state === "ready" &&
                      sup.loaded_model_id === m.model_id;
                    return (
                      <button
                        key={m.model_id}
                        type="button"
                        onClick={() => onSetSelectedModelId(m.model_id)}
                        className={`w-full text-left px-3 py-2.5 rounded-xl border text-xs flex items-center justify-between gap-2 transition ${
                          isSelected
                            ? "bg-violet-500/15 border-violet-500/40 text-violet-100"
                            : "border-zinc-800/80 bg-zinc-900/50 text-zinc-200"
                        }`}
                      >
                        <div className="min-w-0">
                          <div className="font-medium truncate">
                            {m.display_name}
                          </div>
                          <div className="text-[0.6875rem] text-zinc-400 font-mono">
                            {m.quantization}
                            {isWarm ? ` · Warm (${sup.backend})` : ""}
                          </div>
                        </div>
                        {isWarm ? (
                          <CheckCircle2 className="h-4 w-4 text-emerald-400 shrink-0" aria-hidden="true" />
                        ) : isSelected ? (
                          <Check className="h-4 w-4 text-violet-300 shrink-0" aria-hidden="true" />
                        ) : null}
                      </button>
                    );
                  })}
                </div>

                {selectedLocalModel && !isLocalModelWarm && (
                  <button
                    type="button"
                    disabled={isModelBusy === selectedLocalModel.model_id}
                    onClick={() => {
                      onLoadModel(selectedLocalModel.model_id);
                      setMobileRuntimeSheetOpen(false);
                    }}
                    className="w-full mt-1 inline-flex items-center justify-center gap-1.5 px-3 py-2.5 rounded-xl bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                  >
                    {isModelBusy === selectedLocalModel.model_id ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                    ) : (
                      <Play className="h-3.5 w-3.5" aria-hidden="true" />
                    )}
                    Load {selectedLocalModel.display_name} Locally
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
      )}

      <MemoryManagerModal
        open={memoryModalOpen}
        daemonPort={status.daemon_port}
        workspaceId={activeProject?.id ?? null}
        workspaceName={activeProject?.name ?? null}
        onClose={() => setMemoryModalOpen(false)}
        onStatusNotice={(msg) => showSlashNotice("info", msg)}
      />
    </section>
  );
}
