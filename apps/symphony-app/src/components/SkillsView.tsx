import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import {
  ArrowLeft,
  BookOpen,
  ChevronDown,
  ChevronFirst,
  ChevronLast,
  ChevronRight,
  Info,
  Loader2,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  Sparkles,
  Terminal,
  Trash2,
  Wrench,
} from "lucide-react";
import {
  deleteCustomSkill,
  deleteCustomTool,
  deleteMcpServer,
  getCustomTool,
  getSkill,
  listAgentTools,
  listMcpServers,
  listSkills,
  recordErrorLog,
  refreshMcpServer,
  saveCustomSkill,
  saveCustomTool,
  setSkillEnabled,
  setToolEnabled,
  testCustomTool,
  upsertMcpServer,
} from "../api";
import type {
  AgentToolDefinition,
  CustomToolDocument,
  JsToolExecutionResult,
  McpServerView,
  McpTransport,
  SkillDocument,
  SkillSummary,
} from "../types";
import { MarkdownContent } from "./MarkdownContent";
import { MetaTag, StatusDot, StatusPill } from "./ui/Badge";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { Switch } from "./ui/Switch";
import { useToast } from "./ui/Toast";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
  useMediaQuery,
} from "../hooks/useAndroidBackHandler";
import {
  formatDomainLabel,
  getToolPermissions,
  IntelligenceRailPanel,
  SCOPED_TOOL_NAMES,
  TOOL_PERMISSION_BADGE_STYLES,
  type McpStatusFilter,
  type SkillsTab,
} from "./intelligence/IntelligenceRailPanel";
import {
  CUSTOM_TOOL_STARTER_TEMPLATES,
  CustomToolCreateView,
  CustomToolSourceAndTestCards,
  type CustomToolTemplate,
} from "./intelligence/CustomToolSection";

type EditorMode = "view" | "edit" | "create";

const INTELLIGENCE_RAIL_WIDTH_KEY = "symphony.intelligenceRailWidth";
const INTELLIGENCE_RAIL_OPEN_KEY = "symphony.intelligenceRailOpen";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

export interface SkillsViewProps {
  daemonPort: number;
  activeWorkspaceId: string | null;
  isDeviceComputing?: boolean;
  isServingRemoteCompute?: boolean;
  hasMobileNavActivity?: boolean;
  onOpenMobileNav?: () => void;
  onSetSection?: (section: "orchestrate" | "mesh") => void;
  onSkillsCountChange?: (count: number) => void;
}

interface PlaybookDraft {
  name: string;
  domain: string;
  description: string;
  roles: string;
  recommendedTools: string;
  autoMatch: string;
  instructions: string;
}

interface McpDraft {
  name: string;
  type: "stdio" | "http";
  command: string;
  args: string;
  url: string;
}

const PLAYBOOK_STARTER_TEMPLATES: ReadonlyArray<{
  name: string;
  summary: string;
  domain: string;
  description: string;
  roles: string;
  recommendedTools: string;
  autoMatch: string;
  instructions: string;
}> = [
  {
    name: "code-review-checklist",
    summary: "Custom · coder, verifier",
    domain: "custom",
    description:
      "Structured review pass checking architecture, edge cases, and test coverage.",
    roles: "coder, verifier",
    recommendedTools: "file, files, git",
    autoMatch: "code review, pull request, diff",
    instructions: `# Code Review Workflow

1. Inspect changed files via \`git\` diff and \`file\` (\`action: "read"\`).
2. Check error handling, edge cases, and cross-platform invariants.
3. Verify relevant test suites and linters pass before approving.`,
  },
  {
    name: "debug-triage",
    summary: "Custom · researcher, coder",
    domain: "custom",
    description:
      "Reproduce failures, isolate root cause, and verify a minimal surgical fix.",
    roles: "researcher, coder",
    recommendedTools: "files, file, run_shell",
    autoMatch: "debug, bug, regression, crash",
    instructions: `# Debug Triage

1. Reproduce the failure with the narrowest possible command via \`run_shell\`.
2. Trace the failing call path using \`files\` (\`action: "grep"\`) and \`file\`.
3. Apply the smallest surgical fix and re-run verification.`,
  },
  {
    name: "docs-and-release-sync",
    summary: "Custom · researcher",
    domain: "custom",
    description:
      "Keep README, design docs, and release notes aligned with recent changes.",
    roles: "researcher",
    recommendedTools: "file, git",
    autoMatch: "docs, readme, changelog, release notes",
    instructions: `# Docs & Release Sync

1. Inspect recent commits using \`git\` log.
2. Compare changed APIs, flags, or UI patterns against project docs.
3. Update documentation concisely and summarize user-facing changes.`,
  },
];

function createEmptyPlaybookDraft(domain = "custom"): PlaybookDraft {
  return {
    name: "",
    domain,
    description: "",
    roles: "conductor, researcher, coder, verifier",
    recommendedTools: "files, file, run_shell",
    autoMatch: "",
    instructions: `# Workflow

1. Inspect the relevant files using \`files\` (\`action: "grep"\`) and \`file\` (\`action: "read"\`).
2. Apply minimal, surgical edits using \`file\` (\`action: "edit"\`).
3. Verify tests and linters with \`run_shell\`.`,
  };
}

function playbookDraftFromDocument(doc: SkillDocument): PlaybookDraft {
  return {
    name: doc.name,
    domain: doc.domain || "custom",
    description: doc.description || "",
    roles: doc.roles.join(", "),
    recommendedTools: doc.recommended_tools.join(", "),
    autoMatch: doc.auto_match.join(", "),
    instructions: doc.instructions || "",
  };
}

function parseCsvList(raw: string): string[] {
  return raw
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean);
}

function serializeSkillMarkdown(draft: PlaybookDraft): string {
  const cleanName = draft.name.trim();
  const cleanDescription = draft.description.replace(/\s+/g, " ").trim();
  const cleanDomain = draft.domain.trim() || "custom";
  const roles = parseCsvList(draft.roles);
  const tools = parseCsvList(draft.recommendedTools);
  const autoMatch = parseCsvList(draft.autoMatch);

  const lines = [
    "---",
    `name: ${cleanName}`,
    `description: ${cleanDescription || "Custom playbook."}`,
    `domain: ${cleanDomain}`,
    `roles: [${roles.join(", ")}]`,
    `tools: [${tools.join(", ")}]`,
    `auto_match: [${autoMatch.join(", ")}]`,
    "---",
    draft.instructions.trim(),
    "",
  ];
  return lines.join("\n");
}

function createEmptyMcpDraft(): McpDraft {
  return {
    name: "",
    type: "stdio",
    command: "npx",
    args: "-y @modelcontextprotocol/server-filesystem .",
    url: "http://127.0.0.1:8000/mcp",
  };
}

function mcpDraftFromView(view: McpServerView): McpDraft {
  if (view.config.transport.type === "stdio") {
    return {
      name: view.config.name,
      type: "stdio",
      command: view.config.transport.command,
      args: (view.config.transport.args ?? []).join(" "),
      url: "http://127.0.0.1:8000/mcp",
    };
  }
  return {
    name: view.config.name,
    type: "http",
    command: "npx",
    args: "",
    url: view.config.transport.url,
  };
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
    const raw = window.localStorage.getItem(INTELLIGENCE_RAIL_WIDTH_KEY);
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
    const raw = window.localStorage.getItem(INTELLIGENCE_RAIL_OPEN_KEY);
    if (raw === null) return true;
    return raw !== "false";
  } catch {
    return true;
  }
}

export function SkillsView({
  daemonPort,
  activeWorkspaceId,
  isDeviceComputing = false,
  isServingRemoteCompute = false,
  hasMobileNavActivity = false,
  onOpenMobileNav,
  onSetSection,
  onSkillsCountChange,
}: SkillsViewProps) {
  const [tab, setTab] = useState<SkillsTab>("playbooks");
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [selectedSkill, setSelectedSkill] = useState<SkillDocument | null>(
    null,
  );
  const [loadingSkillName, setLoadingSkillName] = useState<string | null>(null);
  const [showRawSkill, setShowRawSkill] = useState(false);

  const [tools, setTools] = useState<AgentToolDefinition[]>([]);
  const [selectedToolName, setSelectedToolName] = useState<string | null>(null);
  const [showToolSchema, setShowToolSchema] = useState(false);
  const [selectedCustomTool, setSelectedCustomTool] =
    useState<CustomToolDocument | null>(null);
  const [loadingCustomTool, setLoadingCustomTool] = useState(false);
  const [customToolDraftSource, setCustomToolDraftSource] = useState(
    CUSTOM_TOOL_STARTER_TEMPLATES[0].source,
  );
  const [confirmDeleteCustomTool, setConfirmDeleteCustomTool] = useState<
    string | null
  >(null);
  const [customToolTestArgs, setCustomToolTestArgs] = useState("{}");
  const [customToolTestResult, setCustomToolTestResult] =
    useState<JsToolExecutionResult | null>(null);
  const [runningCustomToolTest, setRunningCustomToolTest] = useState(false);

  const [mcpServers, setMcpServers] = useState<McpServerView[]>([]);
  const [selectedMcpName, setSelectedMcpName] = useState<string | null>(null);

  // Inline editor state (mirrors AutomateView)
  const [editorMode, setEditorMode] = useState<EditorMode>("view");
  const [playbookDraft, setPlaybookDraft] = useState<PlaybookDraft>(() =>
    createEmptyPlaybookDraft(),
  );
  const [skillEditorPreview, setSkillEditorPreview] = useState(false);
  const [mcpDraft, setMcpDraft] = useState<McpDraft>(() =>
    createEmptyMcpDraft(),
  );
  const isEditing = editorMode === "edit" || editorMode === "create";

  // Studio rail state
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

  // Filters
  const [searchQuery, setSearchQuery] = useState("");
  const [domainFilter, setDomainFilter] = useState<string>("all");
  const [toolCategoryFilter, setToolCategoryFilter] = useState<string>("all");
  const [mcpStatusFilter, setMcpStatusFilter] =
    useState<McpStatusFilter>("all");

  // Status / feedback
  const [loading, setLoading] = useState(false);
  const toast = useToast();
  const lastErrorToastIdRef = useRef<string | null>(null);
  const lastNoticeToastIdRef = useRef<string | null>(null);

  const setError = useCallback(
    (next: string | null) => {
      if (next && next.trim()) {
        lastErrorToastIdRef.current = toast.error(next);
      } else if (lastErrorToastIdRef.current) {
        toast.dismiss(lastErrorToastIdRef.current);
        lastErrorToastIdRef.current = null;
      }
    },
    [toast],
  );

  const reportError = useCallback(
    (err: unknown, fallback: string) => {
      const message =
        err instanceof Error
          ? err.message
          : typeof err === "string" && err.trim()
            ? err
            : fallback;
      setError(message);
      if (message.trim()) {
        void recordErrorLog({
          level: "error",
          source: "ui::skills",
          message,
        });
      }
    },
    [setError],
  );

  const setNotice = useCallback(
    (next: string | null) => {
      if (next && next.trim()) {
        lastNoticeToastIdRef.current = toast.success(next);
      } else if (lastNoticeToastIdRef.current) {
        toast.dismiss(lastNoticeToastIdRef.current);
        lastNoticeToastIdRef.current = null;
      }
    },
    [toast],
  );

  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [confirmDeleteSkill, setConfirmDeleteSkill] = useState<string | null>(
    null,
  );
  const [confirmDeleteMcp, setConfirmDeleteMcp] = useState<string | null>(null);

  // Persist rail state
  useEffect(() => {
    try {
      window.localStorage.setItem(INTELLIGENCE_RAIL_OPEN_KEY, String(railOpen));
    } catch {
      // ignore storage errors
    }
  }, [railOpen]);

  const persistRailWidth = useCallback((width: number) => {
    try {
      window.localStorage.setItem(INTELLIGENCE_RAIL_WIDTH_KEY, String(width));
    } catch {
      // ignore storage errors
    }
  }, []);

  useEffect(() => {
    function handleWindowResize() {
      const containerW = splitContainerRef.current?.clientWidth;
      if (!containerW || window.innerWidth < 1024) return;
      setRailWidth((prev) => clampRailWidth(prev, containerW));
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
      const finalWidth = clampRailWidth(
        drag.startWidth + (e.clientX - drag.startX),
        containerW,
      );
      setRailWidth(finalWidth);
      persistRailWidth(finalWidth);
      railDragRef.current = null;
      setIsResizingRail(false);
    },
    [persistRailWidth],
  );

  const handleRailResizeDoubleClick = useCallback(() => {
    const containerW = splitContainerRef.current?.clientWidth;
    const reset = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
    setRailWidth(reset);
    persistRailWidth(reset);
  }, [persistRailWidth]);

  const handleRailResizeKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      const containerW = splitContainerRef.current?.clientWidth;
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        setRailWidth((prev) => {
          const next = clampRailWidth(prev - RAIL_KEYBOARD_STEP, containerW);
          persistRailWidth(next);
          return next;
        });
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        setRailWidth((prev) => {
          const next = clampRailWidth(prev + RAIL_KEYBOARD_STEP, containerW);
          persistRailWidth(next);
          return next;
        });
      } else if (e.key === "Home" || e.key === "0") {
        e.preventDefault();
        const next = clampRailWidth(RAIL_DEFAULT_WIDTH, containerW);
        setRailWidth(next);
        persistRailWidth(next);
      }
    },
    [persistRailWidth],
  );

  const loadAll = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [sk, tl, mc] = await Promise.all([
        listSkills(daemonPort, activeWorkspaceId),
        listAgentTools(daemonPort),
        listMcpServers(daemonPort),
      ]);
      setSkills(sk);
      onSkillsCountChange?.(sk.length);
      setTools(tl);
      setMcpServers(mc);
    } catch (e) {
      reportError(e, "Failed to load skills & tools from symphony-daemon");
    } finally {
      setLoading(false);
    }
  }, [daemonPort, activeWorkspaceId, onSkillsCountChange, reportError, setError]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const cancelEditing = useCallback(() => {
    const wasCreate = editorMode === "create";
    setEditorMode("view");
    setError(null);
    setConfirmDeleteSkill(null);
    setConfirmDeleteMcp(null);
    if (wasCreate && window.innerWidth < 1024) {
      setMobileDetailOpen(false);
    }
  }, [editorMode, setError]);

  // Escape / Android Back exits inline edit/create mode
  useAndroidBackHandler(
    isEditing,
    () => {
      cancelEditing();
    },
    BACK_PRIORITY.INLINE_EDITOR,
  );

  useAndroidBackHandler(
    isMobileStudioViewport && mobileDetailOpen && !isEditing,
    () => {
      setMobileDetailOpen(false);
    },
    BACK_PRIORITY.MOBILE_DETAIL,
  );

  useEffect(() => {
    if (!isEditing) return;
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        cancelEditing();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isEditing, cancelEditing]);

  const enabledSkillsCount = useMemo(
    () => skills.filter((s) => s.enabled).length,
    [skills],
  );

  const enabledToolsCount = useMemo(
    () => tools.filter((t) => t.enabled !== false).length,
    [tools],
  );

  const connectedMcpCount = useMemo(
    () => mcpServers.filter((m) => m.status.connected).length,
    [mcpServers],
  );

  const selectedTool = useMemo(
    () => tools.find((t) => t.name === selectedToolName) ?? null,
    [tools, selectedToolName],
  );

  const selectedMcp = useMemo(
    () => mcpServers.find((m) => m.config.name === selectedMcpName) ?? null,
    [mcpServers, selectedMcpName],
  );

  const relatedPlaybooksForSelectedTool = useMemo(() => {
    if (!selectedTool) return [];
    return skills.filter((sk) =>
      sk.recommended_tools.includes(selectedTool.name),
    );
  }, [selectedTool, skills]);

  const exposedToolsForSelectedMcp = useMemo(() => {
    if (!selectedMcp) return [];
    return tools.filter((t) => t.mcp_server === selectedMcp.config.name);
  }, [selectedMcp, tools]);

  const handleSelectSkill = useCallback(
    async (name: string, openMobileSheet = true) => {
      setError(null);
      setConfirmDeleteSkill(null);
      setEditorMode("view");
      setLoadingSkillName(name);
      if (openMobileSheet) {
        setMobileDetailOpen(true);
      }
      try {
        const doc = await getSkill(daemonPort, name, activeWorkspaceId);
        setSelectedSkill(doc);
      } catch (e) {
        reportError(e, "Failed to read skill");
        if (openMobileSheet) {
          setMobileDetailOpen(false);
        }
      } finally {
        setLoadingSkillName(null);
      }
    },
    [daemonPort, activeWorkspaceId, reportError, setError],
  );

  // Pre-populate desktop selection for each tab without hijacking mobile list
  useEffect(() => {
    if (
      !selectedSkill &&
      skills.length > 0 &&
      !loadingSkillName &&
      editorMode !== "create"
    ) {
      void handleSelectSkill(skills[0].name, false);
    }
  }, [skills, selectedSkill, loadingSkillName, editorMode, handleSelectSkill]);

  useEffect(() => {
    if (
      tools.length > 0 &&
      (!selectedToolName || !tools.some((t) => t.name === selectedToolName))
    ) {
      setSelectedToolName(tools[0].name);
    }
  }, [tools, selectedToolName]);

  useEffect(() => {
    if (
      mcpServers.length > 0 &&
      (!selectedMcpName ||
        !mcpServers.some((m) => m.config.name === selectedMcpName))
    ) {
      setSelectedMcpName(mcpServers[0].config.name);
    } else if (mcpServers.length === 0 && selectedMcpName !== null) {
      setSelectedMcpName(null);
    }
  }, [mcpServers, selectedMcpName]);

  // --- Inline Playbook Create / Edit ---
  const openCreatePlaybook = useCallback(
    (domain?: string) => {
      setTab("playbooks");
      setError(null);
      setConfirmDeleteSkill(null);
      setSkillEditorPreview(false);
      setPlaybookDraft(createEmptyPlaybookDraft(domain || "custom"));
      setEditorMode("create");
      setMobileDetailOpen(true);
    },
    [setError],
  );

  const applyPlaybookTemplate = (
    tpl: (typeof PLAYBOOK_STARTER_TEMPLATES)[number],
  ) => {
    setPlaybookDraft({
      name: tpl.name,
      domain: tpl.domain,
      description: tpl.description,
      roles: tpl.roles,
      recommendedTools: tpl.recommendedTools,
      autoMatch: tpl.autoMatch,
      instructions: tpl.instructions,
    });
  };

  const openEditPlaybook = (doc: SkillDocument) => {
    if (doc.scope !== "global") return;
    setError(null);
    setConfirmDeleteSkill(null);
    setSkillEditorPreview(false);
    setPlaybookDraft(playbookDraftFromDocument(doc));
    setEditorMode("edit");
    setMobileDetailOpen(true);
  };

  async function handleSavePlaybookDraft() {
    const cleanName = playbookDraft.name.trim();
    if (!cleanName) {
      setError("Enter a playbook slug (lowercase letters, digits, '-' or '_').");
      return;
    }
    if (!/^[a-z0-9_-]{1,64}$/.test(cleanName)) {
      setError(
        "Playbook slug must use only lowercase letters, digits, '-' or '_' (max 64 chars).",
      );
      return;
    }
    if (!playbookDraft.instructions.trim()) {
      setError("Playbook instructions cannot be empty.");
      return;
    }

    setBusyKey("save-skill");
    setError(null);
    setNotice(null);
    try {
      const content = serializeSkillMarkdown(playbookDraft);
      const saved = await saveCustomSkill(daemonPort, cleanName, content);
      setNotice(
        editorMode === "create"
          ? `Created playbook "${saved.name}".`
          : `Updated playbook "${saved.name}".`,
      );
      setEditorMode("view");
      setTab("playbooks");
      setSelectedSkill(saved);
      setMobileDetailOpen(true);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to save playbook");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleDeleteSkill(name: string) {
    setBusyKey(`del-skill-${name}`);
    setError(null);
    try {
      await deleteCustomSkill(daemonPort, name);
      if (selectedSkill?.name === name) {
        setSelectedSkill(null);
        setMobileDetailOpen(false);
      }
      setConfirmDeleteSkill(null);
      setNotice(`Deleted custom playbook "${name}".`);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to delete playbook");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleToggleSkillEnabled(name: string, nextEnabled: boolean) {
    setBusyKey(`toggle-skill-${name}`);
    setError(null);
    setNotice(null);
    try {
      const res = await setSkillEnabled(daemonPort, name, nextEnabled);
      setSkills((prev) =>
        prev.map((sk) =>
          sk.name === name ? { ...sk, enabled: res.enabled } : sk,
        ),
      );
      setSelectedSkill((prev) =>
        prev && prev.name === name ? { ...prev, enabled: res.enabled } : prev,
      );
    } catch (e) {
      reportError(
        e,
        `Failed to ${nextEnabled ? "enable" : "disable"} playbook "${name}"`,
      );
    } finally {
      setBusyKey(null);
    }
  }

  async function handleToggleToolEnabled(name: string, nextEnabled: boolean) {
    setBusyKey(`toggle-tool-${name}`);
    setError(null);
    setNotice(null);
    try {
      const res = await setToolEnabled(daemonPort, name, nextEnabled);
      setTools((prev) =>
        prev.map((t) =>
          t.name === name ? { ...t, enabled: res.enabled } : t,
        ),
      );
    } catch (e) {
      reportError(
        e,
        `Failed to ${nextEnabled ? "enable" : "disable"} tool "${name}"`,
      );
    } finally {
      setBusyKey(null);
    }
  }

  // --- Inline MCP Create / Edit ---
  const openCreateMcp = useCallback(() => {
    setTab("mcp");
    setError(null);
    setConfirmDeleteMcp(null);
    setMcpDraft(createEmptyMcpDraft());
    setEditorMode("create");
    setMobileDetailOpen(true);
  }, [setError]);

  const openEditMcp = (view: McpServerView) => {
    setError(null);
    setConfirmDeleteMcp(null);
    setMcpDraft(mcpDraftFromView(view));
    setEditorMode("edit");
    setMobileDetailOpen(true);
  };

  async function handleSaveMcpDraft() {
    const cleanName = mcpDraft.name.trim();
    if (!cleanName) {
      setError("Enter a unique name for the MCP server.");
      return;
    }
    if (mcpDraft.type === "stdio" && !mcpDraft.command.trim()) {
      setError("Enter a command to launch the Stdio MCP server.");
      return;
    }
    if (mcpDraft.type === "http" && !mcpDraft.url.trim()) {
      setError("Enter an endpoint URL for the Streamable HTTP MCP server.");
      return;
    }

    setBusyKey("save-mcp");
    setError(null);
    setNotice(null);
    try {
      const transport: McpTransport =
        mcpDraft.type === "stdio"
          ? {
              type: "stdio",
              command: mcpDraft.command.trim(),
              args: mcpDraft.args.trim().split(/\s+/).filter(Boolean),
            }
          : {
              type: "http",
              url: mcpDraft.url.trim(),
            };
      const enabled =
        editorMode === "edit" && selectedMcp
          ? selectedMcp.config.enabled
          : true;
      const view = await upsertMcpServer(
        daemonPort,
        cleanName,
        transport,
        enabled,
      );
      setEditorMode("view");
      setTab("mcp");
      setSelectedMcpName(view.config.name);
      setMobileDetailOpen(true);
      setNotice(
        view.status.connected
          ? `Connected MCP server "${view.config.name}" (${view.status.tools_count} tools).`
          : `Saved MCP server "${view.config.name}" (status: ${view.status.last_error ?? "disconnected"}).`,
      );
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to save MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleToggleMcpEnabled(
    server: McpServerView,
    nextEnabled: boolean,
  ) {
    const name = server.config.name;
    setBusyKey(`toggle-mcp-${name}`);
    setError(null);
    setNotice(null);
    try {
      const updated = await upsertMcpServer(
        daemonPort,
        name,
        server.config.transport,
        nextEnabled,
      );
      setMcpServers((prev) =>
        prev.map((m) => (m.config.name === name ? updated : m)),
      );
      await loadAll();
    } catch (e) {
      reportError(
        e,
        `Failed to ${nextEnabled ? "enable" : "disable"} MCP server "${name}"`,
      );
    } finally {
      setBusyKey(null);
    }
  }

  async function handleRefreshMcp(name: string) {
    setBusyKey(`refresh-mcp-${name}`);
    setError(null);
    try {
      const status = await refreshMcpServer(daemonPort, name);
      setNotice(
        status.connected
          ? `Refreshed "${name}": ${status.tools_count} tool(s) available.`
          : `"${name}" failed to connect: ${status.last_error ?? "unknown error"}`,
      );
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to refresh MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  async function handleDeleteMcp(name: string) {
    setBusyKey(`del-mcp-${name}`);
    setError(null);
    try {
      await deleteMcpServer(daemonPort, name);
      if (selectedMcpName === name) {
        setSelectedMcpName(null);
        setMobileDetailOpen(false);
      }
      setConfirmDeleteMcp(null);
      setNotice(`Removed MCP server "${name}".`);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to delete MCP server");
    } finally {
      setBusyKey(null);
    }
  }

  function handleTabChange(next: SkillsTab) {
    setTab(next);
    setSearchQuery("");
    setEditorMode("view");
    setMobileDetailOpen(false);
    setConfirmDeleteSkill(null);
    setConfirmDeleteMcp(null);
    setShowToolSchema(false);
  }

  function jumpToTool(toolName: string) {
    const exists = tools.some((t) => t.name === toolName);
    if (!exists) return;
    setTab("tools");
    setEditorMode("view");
    setSearchQuery("");
    setToolCategoryFilter("all");
    setSelectedToolName(toolName);
    setShowToolSchema(false);
    setMobileDetailOpen(true);
  }

  function jumpToPlaybook(skillName: string) {
    setTab("playbooks");
    setEditorMode("view");
    setSearchQuery("");
    setDomainFilter("all");
    void handleSelectSkill(skillName, true);
  }

  const renderComputePill = () => {
    if (!isDeviceComputing) return null;
    return (
      <button
        type="button"
        onClick={() =>
          onSetSection?.(isServingRemoteCompute ? "mesh" : "orchestrate")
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
    );
  };

  useEffect(() => {
    if (!selectedTool || selectedTool.category !== "custom") {
      setSelectedCustomTool(null);
      setLoadingCustomTool(false);
      setConfirmDeleteCustomTool(null);
      setCustomToolTestResult(null);
      return;
    }
    let cancelled = false;
    setLoadingCustomTool(true);
    setConfirmDeleteCustomTool(null);
    setCustomToolTestResult(null);
    getCustomTool(daemonPort, selectedTool.name)
      .then((doc) => {
        if (cancelled) return;
        setSelectedCustomTool(doc);
        const tpl = CUSTOM_TOOL_STARTER_TEMPLATES.find(
          (t) => t.name === doc.name,
        );
        setCustomToolTestArgs(tpl ? tpl.sampleArgs : "{}");
      })
      .catch((err) => {
        if (cancelled) return;
        setSelectedCustomTool(null);
        setError(String(err));
      })
      .finally(() => {
        if (!cancelled) setLoadingCustomTool(false);
      });
    return () => {
      cancelled = true;
    };
  }, [daemonPort, selectedTool, setError]);

  const openCreateCustomTool = useCallback(() => {
    const first = CUSTOM_TOOL_STARTER_TEMPLATES[0];
    setTab("tools");
    setCustomToolDraftSource(first.source);
    setCustomToolTestArgs(first.sampleArgs);
    setCustomToolTestResult(null);
    setConfirmDeleteCustomTool(null);
    setEditorMode("create");
    setMobileDetailOpen(true);
  }, []);

  const openEditCustomTool = useCallback((doc: CustomToolDocument) => {
    setCustomToolDraftSource(doc.source);
    setConfirmDeleteCustomTool(null);
    setEditorMode("edit");
  }, []);

  const applyCustomToolTemplate = useCallback((tpl: CustomToolTemplate) => {
    setCustomToolDraftSource(tpl.source);
    setCustomToolTestArgs(tpl.sampleArgs);
  }, []);

  const handleSaveCustomToolDraft = useCallback(async () => {
    setBusyKey("save-custom-tool");
    setError(null);
    try {
      const saved = await saveCustomTool(daemonPort, customToolDraftSource);
      const nextTools = await listAgentTools(daemonPort);
      setTools(nextTools);
      setSelectedToolName(saved.name);
      setSelectedCustomTool(saved);
      setEditorMode("view");
      setNotice(`Saved custom tool "${saved.name}".`);
    } catch (err) {
      const msg = String(err);
      setError(msg);
      void recordErrorLog({
        level: "error",
        source: "ui::skills.save_custom_tool",
        message: msg,
      });
    } finally {
      setBusyKey(null);
    }
  }, [customToolDraftSource, daemonPort, setError, setNotice]);

  const handleDeleteCustomTool = useCallback(
    async (name: string) => {
      setBusyKey(`delete-custom-tool-${name}`);
      setError(null);
      try {
        await deleteCustomTool(daemonPort, name);
        const nextTools = await listAgentTools(daemonPort);
        setTools(nextTools);
        setConfirmDeleteCustomTool(null);
        setSelectedCustomTool(null);
        setEditorMode("view");
        if (selectedToolName === name) {
          setSelectedToolName(nextTools[0]?.name ?? null);
        }
        setNotice(`Deleted custom tool "${name}".`);
      } catch (err) {
        const msg = String(err);
        setError(msg);
        void recordErrorLog({
          level: "error",
          source: "ui::skills.delete_custom_tool",
          message: msg,
        });
      } finally {
        setBusyKey(null);
      }
    },
    [daemonPort, selectedToolName, setError, setNotice],
  );

  const handleRunCustomToolTest = useCallback(async () => {
    if (!selectedTool || selectedTool.category !== "custom") return;
    let parsedArgs: Record<string, unknown>;
    try {
      const parsed: unknown = JSON.parse(customToolTestArgs.trim() || "{}");
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        setError("Test arguments must be a JSON object.");
        return;
      }
      parsedArgs = parsed as Record<string, unknown>;
    } catch (err) {
      setError(`Invalid JSON arguments: ${String(err)}`);
      return;
    }

    setRunningCustomToolTest(true);
    setError(null);
    try {
      const res = await testCustomTool(
        daemonPort,
        selectedTool.name,
        parsedArgs,
        activeWorkspaceId,
        editorMode === "edit" ? customToolDraftSource : null,
      );
      setCustomToolTestResult(res);
    } catch (err) {
      setError(String(err));
    } finally {
      setRunningCustomToolTest(false);
    }
  }, [
    activeWorkspaceId,
    customToolDraftSource,
    customToolTestArgs,
    daemonPort,
    editorMode,
    selectedTool,
    setError,
  ]);

  const renderHeaderStatusPill = () => {
    if (editorMode === "create") {
      return <StatusPill tone="neutral">Draft</StatusPill>;
    }
    if (editorMode === "edit") {
      return <StatusPill tone="neutral">Editing</StatusPill>;
    }
    if (tab === "playbooks" && selectedSkill) {
      return (
        <StatusPill
          tone={selectedSkill.enabled ? "emerald" : "neutral"}
          dotColor={selectedSkill.enabled ? "bg-emerald-400" : undefined}
        >
          {selectedSkill.enabled ? "Enabled" : "Disabled"}
        </StatusPill>
      );
    }
    if (tab === "tools" && selectedTool) {
      const enabled = selectedTool.enabled !== false;
      return (
        <StatusPill
          tone={enabled ? "emerald" : "neutral"}
          dotColor={enabled ? "bg-emerald-400" : undefined}
        >
          {enabled ? "Enabled" : "Disabled"}
        </StatusPill>
      );
    }
    if (tab === "mcp" && selectedMcp) {
      if (!selectedMcp.config.enabled) {
        return <StatusPill tone="neutral">Disabled</StatusPill>;
      }
      return (
        <StatusPill
          tone={selectedMcp.status.connected ? "emerald" : "rose"}
          dotColor={
            selectedMcp.status.connected ? "bg-emerald-400" : "bg-rose-400"
          }
        >
          {selectedMcp.status.connected ? "Connected" : "Offline"}
        </StatusPill>
      );
    }
    return null;
  };

  const renderSettingRow = (
    label: string,
    detailContent: ReactNode,
    editContent?: ReactNode,
    htmlFor?: string,
  ) => (
    <div className="px-4 py-3 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-1.5 sm:gap-4 min-h-[46px]">
      {htmlFor && isEditing ? (
        <label htmlFor={htmlFor} className="text-xs text-zinc-400 shrink-0">
          {label}
        </label>
      ) : (
        <span className="text-xs text-zinc-400 shrink-0">{label}</span>
      )}
      <div className="w-full sm:w-auto sm:flex sm:justify-end sm:min-w-0 sm:flex-1 sm:max-w-md">
        {isEditing && editContent !== undefined ? editContent : detailContent}
      </div>
    </div>
  );

  const renderRail = (variant: "desktop" | "mobile") => (
    <IntelligenceRailPanel
      variant={variant}
      tab={tab}
      skills={skills}
      tools={tools}
      mcpServers={mcpServers}
      selectedSkillName={selectedSkill?.name ?? null}
      selectedToolName={selectedToolName}
      selectedMcpName={selectedMcpName}
      isCreating={editorMode === "create"}
      loadingSkillName={loadingSkillName}
      loading={loading}
      busyKey={busyKey}
      searchQuery={searchQuery}
      domainFilter={domainFilter}
      toolCategoryFilter={toolCategoryFilter}
      mcpStatusFilter={mcpStatusFilter}
      enabledSkillsCount={enabledSkillsCount}
      enabledToolsCount={enabledToolsCount}
      connectedMcpCount={connectedMcpCount}
      onTabChange={handleTabChange}
      onSetSearchQuery={setSearchQuery}
      onSetDomainFilter={setDomainFilter}
      onSetToolCategoryFilter={setToolCategoryFilter}
      onSetMcpStatusFilter={setMcpStatusFilter}
      onSelectSkill={(name) => void handleSelectSkill(name, variant === "mobile")}
      onToggleSkillEnabled={(name, next) =>
        void handleToggleSkillEnabled(name, next)
      }
      onSelectTool={(name) => {
        setSelectedToolName(name);
        setEditorMode("view");
        setShowToolSchema(false);
        if (variant === "mobile") setMobileDetailOpen(true);
      }}
      onToggleToolEnabled={(name, next) =>
        void handleToggleToolEnabled(name, next)
      }
      onSelectMcp={(name) => {
        setSelectedMcpName(name);
        setEditorMode("view");
        setConfirmDeleteMcp(null);
        if (variant === "mobile") setMobileDetailOpen(true);
      }}
      onToggleMcpEnabled={(server, next) =>
        void handleToggleMcpEnabled(server, next)
      }
      onCreatePlaybook={(domain) => openCreatePlaybook(domain)}
      onCreateCustomTool={openCreateCustomTool}
      onCreateMcp={openCreateMcp}
      onRefresh={() => void loadAll()}
    />
  );

  const activeBreadcrumbSection =
    tab === "playbooks" ? "Playbooks" : tab === "tools" ? "Tools" : "MCP";

  const activeHeaderTitle =
    editorMode === "create"
      ? tab === "playbooks"
        ? "New Playbook"
        : tab === "tools"
          ? "New Custom Tool"
          : "Connect MCP Server"
      : tab === "playbooks"
        ? (selectedSkill?.name ?? "Playbooks")
        : tab === "tools"
          ? (selectedTool?.name ?? "Tools")
          : (selectedMcp?.config.name ?? "MCP Servers");

  const inputClass =
    "w-full h-9 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30";
  const monoInputClass = `${inputClass} font-mono`;

  const activeFormId =
    tab === "playbooks"
      ? "playbook-editor-form"
      : tab === "tools"
        ? "custom-tool-editor-form"
        : "mcp-editor-form";
  const activeSaveBusy =
    tab === "playbooks"
      ? busyKey === "save-skill"
      : tab === "tools"
        ? busyKey === "save-custom-tool"
        : busyKey === "save-mcp";

  return (
    <section className="flex-1 flex flex-col min-h-0">
      <div
        ref={splitContainerRef}
        className={`flex-1 flex min-h-0 overflow-hidden bg-zinc-950 ${
          isResizingRail ? "select-none cursor-col-resize" : ""
        }`}
      >
        {/* Desktop Resizable Studio Rail */}
        {railOpen && (
          <>
            <aside
              style={{ width: `${railWidth}px` }}
              className="hidden lg:flex shrink-0 bg-zinc-900/35 flex-col min-w-0 min-h-0"
            >
              {renderRail("desktop")}
            </aside>
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize intelligence panel"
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

        {/* Mobile / Tablet Page 1: Full-Screen Tabbed List */}
        {!mobileDetailOpen && editorMode !== "create" && (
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
                    Intelligence
                  </div>
                  <div className="text-[0.6875rem] font-mono tabular-nums text-zinc-400 truncate leading-tight mt-0.5">
                    {enabledSkillsCount}/{skills.length} playbooks ·{" "}
                    {connectedMcpCount} MCP
                  </div>
                </div>
              </div>

              <div className="flex items-center gap-1.5 shrink-0">
                {renderComputePill()}
              </div>
            </header>

            {renderRail("mobile")}
          </div>
        )}

        {/* Main Detail / Inline Editor Column */}
        <div
          className={`${
            mobileDetailOpen || editorMode === "create"
              ? "flex"
              : "hidden lg:flex"
          } flex-1 flex-col min-w-0 min-h-0 bg-zinc-950 ${
            isResizingRail ? "pointer-events-none" : ""
          }`}
        >
          {/* Mobile / Tablet Navigation-Only Header */}
          <header className="lg:hidden safe-top md:pt-2.5 pb-2.5 px-3.5 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2.5 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0 flex-1">
              <button
                type="button"
                onClick={() => {
                  if (isEditing) {
                    cancelEditing();
                  } else {
                    setMobileDetailOpen(false);
                    setConfirmDeleteSkill(null);
                    setConfirmDeleteMcp(null);
                  }
                }}
                aria-label={
                  isEditing ? "Cancel editing" : "Back to intelligence list"
                }
                className="h-11 w-11 -ml-1.5 rounded-full text-zinc-200 hover:text-zinc-50 hover:bg-zinc-800/60 active:bg-zinc-800/80 flex items-center justify-center shrink-0 transition"
              >
                <ArrowLeft className="h-5 w-5" aria-hidden="true" />
              </button>
              <span
                className={`${
                  editorMode === "create" ? "" : "font-mono"
                } text-sm font-semibold text-zinc-100 truncate`}
              >
                {activeHeaderTitle}
              </span>
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
              {renderHeaderStatusPill()}
            </div>
          </header>

          {/* Desktop Navigation-Only Single-Line Header */}
          <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0">
              <button
                type="button"
                onClick={() => setRailOpen((prev) => !prev)}
                title={
                  railOpen ? "Hide intelligence rail" : "Show intelligence rail"
                }
                aria-label={
                  railOpen ? "Hide intelligence rail" : "Show intelligence rail"
                }
                className="h-7 w-7 rounded-full border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
              >
                {railOpen ? (
                  <ChevronFirst className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <ChevronLast className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>

              {editorMode !== "create" && (
                <>
                  <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                    <Sparkles
                      className="h-3.5 w-3.5 text-violet-400"
                      aria-hidden="true"
                    />
                    <span>{activeBreadcrumbSection}</span>
                  </span>
                  <span className="text-zinc-600 text-xs shrink-0">/</span>
                </>
              )}

              <span
                className={`${
                  editorMode === "create" ? "" : "font-mono"
                } text-sm font-semibold text-zinc-100 truncate`}
              >
                {activeHeaderTitle}
              </span>
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {!railOpen && !isEditing && tab === "playbooks" && (
                <button
                  type="button"
                  onClick={() => openCreatePlaybook()}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New
                </button>
              )}
              {!railOpen && !isEditing && tab === "tools" && (
                <button
                  type="button"
                  onClick={openCreateCustomTool}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  New
                </button>
              )}
              {!railOpen && !isEditing && tab === "mcp" && (
                <button
                  type="button"
                  onClick={openCreateMcp}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-900/80 hover:border-violet-500/60 text-xs font-medium text-zinc-200 transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  Connect
                </button>
              )}
              {renderHeaderStatusPill()}
            </div>
          </header>

          {/* Shared-Skeleton Detail & Inline Editor Canvas */}
          <div className="flex-1 overflow-y-auto min-h-0 px-4 sm:px-6 py-5 safe-bottom">
            {/* PLAYBOOKS VIEW / EDIT / CREATE */}
            {tab === "playbooks" &&
              (editorMode === "create" || selectedSkill ? (
                <form
                  id="playbook-editor-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (isEditing) {
                      void handleSavePlaybookDraft();
                    }
                  }}
                  className="max-w-3xl mx-auto space-y-5 pb-4"
                >
                  {/* Starter Templates (Create mode only) */}
                  {editorMode === "create" && (
                    <div className="space-y-2">
                      <div className="text-xs font-medium text-zinc-400 px-0.5">
                        Start from a template
                      </div>
                      <div className="flex sm:grid sm:grid-cols-3 gap-2.5 overflow-x-auto no-scrollbar pb-1 sm:pb-0">
                        {PLAYBOOK_STARTER_TEMPLATES.map((tpl) => (
                          <button
                            key={tpl.name}
                            type="button"
                            onClick={() => applyPlaybookTemplate(tpl)}
                            className="group w-56 sm:w-auto shrink-0 rounded-xl border border-zinc-800 bg-zinc-900/50 hover:border-violet-500/45 hover:bg-zinc-900/80 p-3.5 text-left transition space-y-1"
                          >
                            <div className="font-mono text-xs font-semibold text-zinc-100 group-hover:text-violet-200 transition truncate">
                              {tpl.name}
                            </div>
                            <div className="text-[0.6875rem] font-mono text-zinc-500">
                              {tpl.summary}
                            </div>
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* 1. Unboxed Hero / Identity + Inline Actions */}
                  <div className="space-y-3">
                    <div className="flex flex-col sm:flex-row sm:items-start sm:justify-between gap-3 sm:gap-4">
                      <div className="min-w-0 flex-1 space-y-1.5">
                        {/* Domain & Scope Eyebrow Slot */}
                        <div className="h-7 flex items-center gap-2">
                          {isEditing ? (
                            <>
                              <label
                                htmlFor="playbook-draft-domain"
                                className="sr-only"
                              >
                                Domain
                              </label>
                              <select
                                id="playbook-draft-domain"
                                value={playbookDraft.domain}
                                onChange={(e) =>
                                  setPlaybookDraft((prev) => ({
                                    ...prev,
                                    domain: e.target.value,
                                  }))
                                }
                                className="h-7 rounded-lg border border-zinc-700 bg-zinc-900 px-2 text-xs text-zinc-200 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                              >
                                <option value="custom">Custom</option>
                                <option value="core_engineering">Core</option>
                                <option value="language_stack">Languages</option>
                                <option value="quality_security">
                                  Security &amp; Quality
                                </option>
                                <option value="git_docs_ops">Git &amp; Ops</option>
                              </select>
                              <MetaTag tone="violet">custom</MetaTag>
                            </>
                          ) : (
                            selectedSkill && (
                              <span className="text-xs font-mono text-zinc-400 truncate">
                                {formatDomainLabel(selectedSkill.domain)} ·{" "}
                                {selectedSkill.scope === "global"
                                  ? "custom"
                                  : selectedSkill.scope}
                              </span>
                            )
                          )}
                        </div>

                        {/* Title / Slug Slot */}
                        <div className="min-h-[36px] flex items-center">
                          {editorMode === "create" ? (
                            <>
                              <label
                                htmlFor="playbook-draft-slug"
                                className="sr-only"
                              >
                                Playbook slug
                              </label>
                              <input
                                id="playbook-draft-slug"
                                type="text"
                                value={playbookDraft.name}
                                onChange={(e) =>
                                  setPlaybookDraft((prev) => ({
                                    ...prev,
                                    name: e.target.value,
                                  }))
                                }
                                placeholder="e.g. my-custom-playbook"
                                className="w-full h-9 rounded-lg border border-zinc-700 bg-zinc-900 px-3 font-mono text-base font-semibold tracking-tight text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                                required
                              />
                            </>
                          ) : (
                            <h2 className="font-mono text-base md:text-lg font-semibold tracking-tight text-zinc-100 leading-snug truncate">
                              {selectedSkill?.name}
                            </h2>
                          )}
                        </div>
                      </div>

                      {/* Inline Action Row (Detail always; Edit on sm+ since mobile uses sticky bottom bar) */}
                      <div
                        className={`${
                          isEditing ? "hidden sm:flex" : "flex"
                        } items-center gap-2 shrink-0 sm:pt-7`}
                      >
                        {isEditing ? (
                          <>
                            <button
                              key="playbook-cancel"
                              type="button"
                              onClick={cancelEditing}
                              className="h-9 px-3.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                            >
                              Cancel
                            </button>
                            <button
                              key="playbook-save"
                              type="button"
                              disabled={busyKey === "save-skill"}
                              onClick={() => void handleSavePlaybookDraft()}
                              className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                            >
                              {busyKey === "save-skill" && (
                                <Loader2
                                  className="h-3.5 w-3.5 animate-spin"
                                  aria-hidden="true"
                                />
                              )}
                              {editorMode === "create"
                                ? "Create Playbook"
                                : "Save Changes"}
                            </button>
                          </>
                        ) : (
                          selectedSkill &&
                          selectedSkill.scope === "global" && (
                            <>
                              <button
                                key="playbook-edit"
                                type="button"
                                onClick={() => openEditPlaybook(selectedSkill)}
                                className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 px-4 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                              >
                                <Pencil
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                                Edit
                              </button>
                              <button
                                key="playbook-delete"
                                type="button"
                                onClick={() =>
                                  setConfirmDeleteSkill(
                                    confirmDeleteSkill === selectedSkill.name
                                      ? null
                                      : selectedSkill.name,
                                  )
                                }
                                className="inline-flex items-center justify-center h-10 w-10 sm:h-9 sm:w-9 rounded-full border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 text-zinc-400 hover:text-rose-200 transition shrink-0"
                                title="Delete custom playbook"
                                aria-label="Delete custom playbook"
                              >
                                <Trash2
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                              </button>
                            </>
                          )
                        )}
                      </div>
                    </div>

                    {!isEditing &&
                      selectedSkill &&
                      confirmDeleteSkill === selectedSkill.name && (
                        <div className="rounded-xl border border-rose-500/35 overflow-hidden">
                          <InlineConfirm
                            variant="bar"
                            prompt={`Delete custom playbook "${selectedSkill.name}"?`}
                            confirmLabel="Confirm Delete"
                            busy={busyKey === `del-skill-${selectedSkill.name}`}
                            onConfirm={() =>
                              void handleDeleteSkill(selectedSkill.name)
                            }
                            onCancel={() => setConfirmDeleteSkill(null)}
                          />
                        </div>
                      )}
                  </div>

                  {/* Disabled Status Note */}
                  {!isEditing && selectedSkill && !selectedSkill.enabled && (
                    <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 px-3.5 py-2.5 text-xs text-zinc-400 flex items-center gap-2">
                      <Info
                        className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                        aria-hidden="true"
                      />
                      <span>
                        Disabled — excluded from auto-matching and agent system
                        prompts.
                      </span>
                    </div>
                  )}

                  {/* 2. Overview & Matching Card (Identical row-by-row skeleton in View & Edit) */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3 flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-zinc-400">
                        Overview &amp; Matching
                      </span>
                      {editorMode !== "create" && selectedSkill && (
                        <div className="inline-flex items-center gap-2">
                          <span className="text-xs text-zinc-400">
                            {selectedSkill.enabled ? "Enabled" : "Disabled"}
                          </span>
                          <Switch
                            checked={selectedSkill.enabled}
                            disabled={
                              busyKey === `toggle-skill-${selectedSkill.name}`
                            }
                            label={`${selectedSkill.enabled ? "Disable" : "Enable"} ${selectedSkill.name} playbook`}
                            onChange={() =>
                              void handleToggleSkillEnabled(
                                selectedSkill.name,
                                !selectedSkill.enabled,
                              )
                            }
                          />
                        </div>
                      )}
                    </div>

                    {renderSettingRow(
                      "Description",
                      <span className="text-xs text-zinc-200 sm:text-right leading-relaxed">
                        {selectedSkill?.description || "—"}
                      </span>,
                      <input
                        id="playbook-draft-description"
                        type="text"
                        value={playbookDraft.description}
                        onChange={(e) =>
                          setPlaybookDraft((prev) => ({
                            ...prev,
                            description: e.target.value,
                          }))
                        }
                        placeholder="Describe when agents should load this playbook…"
                        className={inputClass}
                      />,
                      "playbook-draft-description",
                    )}

                    {renderSettingRow(
                      "Roles",
                      selectedSkill && selectedSkill.roles.length > 0 ? (
                        <div className="flex flex-wrap sm:justify-end gap-1">
                          {selectedSkill.roles.map((r) => (
                            <span
                              key={r}
                              className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[0.6875rem]"
                            >
                              {r}
                            </span>
                          ))}
                        </div>
                      ) : (
                        <span className="text-xs text-zinc-500">All roles</span>
                      ),
                      <input
                        id="playbook-draft-roles"
                        type="text"
                        value={playbookDraft.roles}
                        onChange={(e) =>
                          setPlaybookDraft((prev) => ({
                            ...prev,
                            roles: e.target.value,
                          }))
                        }
                        placeholder="conductor, researcher, coder, verifier"
                        className={monoInputClass}
                      />,
                      "playbook-draft-roles",
                    )}

                    {renderSettingRow(
                      "Recommended Tools",
                      selectedSkill &&
                        selectedSkill.recommended_tools.length > 0 ? (
                        <div className="flex flex-wrap sm:justify-end gap-1">
                          {selectedSkill.recommended_tools.map((t) => {
                            const isRegistered = tools.some(
                              (tool) => tool.name === t,
                            );
                            return isRegistered ? (
                              <button
                                key={t}
                                type="button"
                                onClick={() => jumpToTool(t)}
                                title={`Inspect ${t} tool`}
                                className="px-2 py-0.5 rounded-full bg-zinc-800 hover:bg-zinc-700 text-zinc-200 font-mono text-[0.6875rem] transition"
                              >
                                {t}
                              </button>
                            ) : (
                              <span
                                key={t}
                                className="px-2 py-0.5 rounded-md bg-zinc-800 text-zinc-300 font-mono text-[0.6875rem]"
                              >
                                {t}
                              </span>
                            );
                          })}
                        </div>
                      ) : (
                        <span className="text-xs text-zinc-500">None</span>
                      ),
                      <input
                        id="playbook-draft-tools"
                        type="text"
                        value={playbookDraft.recommendedTools}
                        onChange={(e) =>
                          setPlaybookDraft((prev) => ({
                            ...prev,
                            recommendedTools: e.target.value,
                          }))
                        }
                        placeholder="files, file, run_shell"
                        className={monoInputClass}
                      />,
                      "playbook-draft-tools",
                    )}

                    {(isEditing ||
                      (selectedSkill &&
                        selectedSkill.auto_match.length > 0)) &&
                      renderSettingRow(
                        "Auto-match",
                        selectedSkill && selectedSkill.auto_match.length > 0 ? (
                          <div className="flex flex-wrap sm:justify-end gap-1">
                            {selectedSkill.auto_match.map((kw) => (
                              <MetaTag key={kw} mono>
                                {kw}
                              </MetaTag>
                            ))}
                          </div>
                        ) : (
                          <span className="text-xs text-zinc-500">None</span>
                        ),
                        <input
                          id="playbook-draft-automatch"
                          type="text"
                          value={playbookDraft.autoMatch}
                          onChange={(e) =>
                            setPlaybookDraft((prev) => ({
                              ...prev,
                              autoMatch: e.target.value,
                            }))
                          }
                          placeholder="comma-separated keywords"
                          className={monoInputClass}
                        />,
                        "playbook-draft-automatch",
                      )}
                  </section>

                  {/* 3. Instructions Card (Inline Markdown / Raw / Editor) */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
                    <div className="px-4 py-2.5 border-b border-zinc-800/80 flex items-center justify-between gap-2">
                      {isEditing ? (
                        <label
                          htmlFor="playbook-draft-instructions"
                          className="text-xs font-semibold text-zinc-400"
                        >
                          Instructions (SKILL.md)
                        </label>
                      ) : (
                        <span className="text-xs font-semibold text-zinc-400">
                          Instructions (SKILL.md)
                        </span>
                      )}

                      {isEditing ? (
                        <SegmentedControl
                          size="sm"
                          ariaLabel="Playbook editor view"
                          value={skillEditorPreview ? "preview" : "edit"}
                          onChange={(v) =>
                            setSkillEditorPreview(v === "preview")
                          }
                          options={[
                            { value: "edit", label: "Edit" },
                            { value: "preview", label: "Preview" },
                          ]}
                        />
                      ) : (
                        <SegmentedControl
                          size="sm"
                          ariaLabel="Playbook view format"
                          value={showRawSkill ? "raw" : "formatted"}
                          onChange={(v) => setShowRawSkill(v === "raw")}
                          options={[
                            { value: "formatted", label: "Formatted" },
                            { value: "raw", label: "Raw" },
                          ]}
                        />
                      )}
                    </div>

                    <div className="p-4 sm:p-5">
                      {isEditing ? (
                        skillEditorPreview ? (
                          <MarkdownContent
                            content={playbookDraft.instructions}
                            compact
                          />
                        ) : (
                          <textarea
                            id="playbook-draft-instructions"
                            rows={12}
                            value={playbookDraft.instructions}
                            onChange={(e) =>
                              setPlaybookDraft((prev) => ({
                                ...prev,
                                instructions: e.target.value,
                              }))
                            }
                            placeholder="# Workflow&#10;&#10;1. Describe the steps agents should follow…"
                            className="w-full rounded-xl border border-zinc-700 bg-zinc-950 p-3 text-xs font-mono leading-relaxed text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 resize-y"
                            required
                          />
                        )
                      ) : showRawSkill ? (
                        <pre className="text-xs text-zinc-200 whitespace-pre-wrap font-mono overflow-x-auto leading-relaxed">
                          {selectedSkill?.instructions}
                        </pre>
                      ) : (
                        <MarkdownContent
                          content={selectedSkill?.instructions ?? ""}
                          compact
                        />
                      )}
                    </div>
                  </section>
                </form>
              ) : (
                <div className="h-full flex flex-col items-center justify-center text-center text-zinc-500 py-16">
                  <div className="h-11 w-11 rounded-2xl border border-zinc-800 bg-zinc-900/60 flex items-center justify-center mb-3">
                    <BookOpen
                      className="h-5 w-5 text-zinc-500"
                      aria-hidden="true"
                    />
                  </div>
                  <p className="text-xs font-medium text-zinc-300">
                    Select a playbook
                  </p>
                  <p className="text-xs text-zinc-500 max-w-xs mt-1">
                    Inspect SKILL.md workflows, roles, and recommended tools in
                    the rail.
                  </p>
                </div>
              ))}

            {/* TOOL DETAIL / CUSTOM TOOL CREATE & EDIT */}
            {tab === "tools" &&
              (editorMode === "create" ? (
                <CustomToolCreateView
                  draftSource={customToolDraftSource}
                  onChangeDraft={setCustomToolDraftSource}
                  onApplyTemplate={applyCustomToolTemplate}
                  onCancel={cancelEditing}
                  onSave={() => void handleSaveCustomToolDraft()}
                  saving={busyKey === "save-custom-tool"}
                />
              ) : selectedTool ? (
                <form
                  id="custom-tool-editor-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (editorMode === "edit") {
                      void handleSaveCustomToolDraft();
                    }
                  }}
                  className="max-w-3xl mx-auto space-y-5 pb-4"
                >
                  {/* 1. Unboxed Hero + Inline Custom Tool Actions */}
                  <div className="flex flex-col sm:flex-row sm:items-start sm:justify-between gap-3 sm:gap-4">
                    <div className="min-w-0 flex-1 space-y-1.5">
                      <div className="h-7 flex items-center gap-2">
                        <span className="text-xs font-mono text-zinc-400 truncate">
                          {selectedTool.category} ·{" "}
                          {selectedTool.mcp_server
                            ? `mcp:${selectedTool.mcp_server}`
                            : selectedTool.category === "custom"
                              ? "global · .js"
                              : "built-in"}
                        </span>
                      </div>
                      <div className="min-h-[36px] flex items-center gap-2 flex-wrap">
                        <h2 className="font-mono text-base md:text-lg font-semibold tracking-tight text-zinc-100 break-all leading-snug">
                          {selectedTool.name}
                        </h2>
                        {selectedTool.category === "custom" && (
                          <MetaTag tone="violet">custom</MetaTag>
                        )}
                        {selectedTool.requires_code_exec && (
                          <MetaTag tone="amber">
                            <Terminal className="h-3 w-3" aria-hidden="true" />
                            code-exec
                          </MetaTag>
                        )}
                      </div>
                    </div>

                    {selectedTool.category === "custom" && (
                      <div
                        className={`${
                          editorMode === "edit" ? "hidden sm:flex" : "flex"
                        } items-center gap-2 shrink-0 sm:pt-7`}
                      >
                        {editorMode === "edit" ? (
                          <>
                            <button
                              type="button"
                              onClick={cancelEditing}
                              className="h-9 px-3.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                            >
                              Cancel
                            </button>
                            <button
                              type="submit"
                              disabled={busyKey === "save-custom-tool"}
                              className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                            >
                              {busyKey === "save-custom-tool" && (
                                <Loader2
                                  className="h-3.5 w-3.5 animate-spin"
                                  aria-hidden="true"
                                />
                              )}
                              Save Changes
                            </button>
                          </>
                        ) : (
                          <>
                            <button
                              type="button"
                              disabled={!selectedCustomTool}
                              onClick={() =>
                                selectedCustomTool &&
                                openEditCustomTool(selectedCustomTool)
                              }
                              className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 sm:h-9 px-3.5 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 disabled:opacity-50 text-zinc-200 text-xs font-medium transition"
                            >
                              <Pencil
                                className="h-3.5 w-3.5"
                                aria-hidden="true"
                              />
                              Edit
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                setConfirmDeleteCustomTool(
                                  confirmDeleteCustomTool === selectedTool.name
                                    ? null
                                    : selectedTool.name,
                                )
                              }
                              className="inline-flex items-center justify-center h-10 w-10 sm:h-9 sm:w-9 rounded-full border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 text-zinc-400 hover:text-rose-200 transition shrink-0"
                              title="Delete custom tool"
                              aria-label="Delete custom tool"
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

                  {confirmDeleteCustomTool === selectedTool.name && (
                    <InlineConfirm
                      variant="bar"
                      prompt={`Delete custom tool "${selectedTool.name}"?`}
                      confirmLabel="Confirm Delete"
                      busy={
                        busyKey === `delete-custom-tool-${selectedTool.name}`
                      }
                      onConfirm={() =>
                        void handleDeleteCustomTool(selectedTool.name)
                      }
                      onCancel={() => setConfirmDeleteCustomTool(null)}
                    />
                  )}

                  {selectedTool.enabled === false && (
                    <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 px-3.5 py-2.5 text-xs text-zinc-400 flex items-center gap-2">
                      <Info
                        className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                        aria-hidden="true"
                      />
                      <span>
                        Disabled — hidden from agent tool schemas and blocked on
                        subsequent runs.
                      </span>
                    </div>
                  )}

                  {/* 2. Description Card */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
                    <div className="px-4 py-3 border-b border-zinc-800/80 flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-zinc-400">
                        Description
                      </span>
                      {!selectedTool.mcp_server && (
                        <div className="inline-flex items-center gap-2">
                          <span className="text-xs text-zinc-400">
                            {selectedTool.enabled !== false
                              ? "Enabled"
                              : "Disabled"}
                          </span>
                          <Switch
                            checked={selectedTool.enabled !== false}
                            disabled={
                              busyKey === `toggle-tool-${selectedTool.name}`
                            }
                            label={`${selectedTool.enabled !== false ? "Disable" : "Enable"} ${selectedTool.name} tool`}
                            onChange={() =>
                              void handleToggleToolEnabled(
                                selectedTool.name,
                                selectedTool.enabled === false,
                              )
                            }
                          />
                        </div>
                      )}
                    </div>
                    <div className="p-4">
                      <p className="text-sm text-zinc-200 leading-relaxed">
                        {selectedTool.description}
                      </p>
                    </div>
                  </section>

                  {/* 3. Governance & Roles Card */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3">
                      <span className="text-xs font-semibold text-zinc-400">
                        Governance &amp; Roles
                      </span>
                    </div>

                    {renderSettingRow(
                      "Permissions",
                      <div className="flex flex-wrap sm:justify-end gap-1.5">
                        {SCOPED_TOOL_NAMES.has(selectedTool.name) ? (
                          <MetaTag tone="violet">scoped</MetaTag>
                        ) : (
                          getToolPermissions(selectedTool).map((perm) => (
                            <span
                              key={perm}
                              className={`px-2 py-0.5 rounded-md text-[0.6875rem] font-medium ${
                                TOOL_PERMISSION_BADGE_STYLES[perm] ??
                                "bg-zinc-800 text-zinc-300"
                              }`}
                            >
                              {perm}
                            </span>
                          ))
                        )}
                      </div>,
                    )}

                    {renderSettingRow(
                      "Allowed Roles",
                      <div className="flex flex-wrap sm:justify-end gap-1">
                        {selectedTool.allowed_roles.map((role) => (
                          <span
                            key={role}
                            className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[0.6875rem]"
                          >
                            {role}
                          </span>
                        ))}
                      </div>,
                    )}

                    {renderSettingRow(
                      "Source",
                      <div className="sm:text-right space-y-0.5">
                        <div className="font-mono text-xs text-zinc-200 break-all">
                          {selectedTool.mcp_server
                            ? `MCP server: ${selectedTool.mcp_server}`
                            : selectedTool.custom_tool_path
                              ? selectedTool.custom_tool_path
                              : "Built-in Symphony runtime"}
                        </div>
                        {SCOPED_TOOL_NAMES.has(selectedTool.name) && (
                          <p className="text-[0.6875rem] text-zinc-500">
                            Governed by active Trust Profile &amp; Permissions
                            rules.
                          </p>
                        )}
                      </div>,
                    )}
                  </section>

                  {selectedTool.category === "custom" && (
                    <CustomToolSourceAndTestCards
                      customDoc={selectedCustomTool}
                      loadingDoc={loadingCustomTool}
                      isEditing={editorMode === "edit"}
                      draftSource={customToolDraftSource}
                      onChangeDraft={setCustomToolDraftSource}
                      testArgs={customToolTestArgs}
                      onChangeTestArgs={setCustomToolTestArgs}
                      testResult={customToolTestResult}
                      runningTest={runningCustomToolTest}
                      onRunTest={() => void handleRunCustomToolTest()}
                    />
                  )}

                  {/* 4. Related Playbooks */}
                  {relatedPlaybooksForSelectedTool.length > 0 && (
                    <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                      <div className="px-4 py-3 flex items-center justify-between">
                        <span className="text-xs font-semibold text-zinc-400">
                          Recommended By Playbooks
                        </span>
                        <span className="font-mono text-[0.6875rem] text-zinc-500">
                          {relatedPlaybooksForSelectedTool.length}
                        </span>
                      </div>
                      <div className="p-3.5 flex flex-wrap gap-1.5">
                        {relatedPlaybooksForSelectedTool.map((sk) => (
                          <button
                            key={sk.name}
                            type="button"
                            onClick={() => jumpToPlaybook(sk.name)}
                            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-950/80 hover:border-violet-500/45 hover:text-violet-200 font-mono text-xs text-zinc-300 transition"
                          >
                            <StatusDot
                              tone={sk.enabled ? "emerald" : "neutral"}
                            />
                            {sk.name}
                          </button>
                        ))}
                      </div>
                    </section>
                  )}

                  {/* 5. Collapsible Parameters Schema */}
                  {selectedTool.parameters_schema &&
                    Object.keys(selectedTool.parameters_schema).length > 0 && (
                      <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
                        <button
                          type="button"
                          onClick={() => setShowToolSchema((prev) => !prev)}
                          aria-expanded={showToolSchema}
                          className="w-full px-4 py-3 flex items-center justify-between text-xs font-semibold text-zinc-400 hover:bg-zinc-800/40 transition"
                        >
                          <span>Parameters Schema</span>
                          {showToolSchema ? (
                            <ChevronDown
                              className="h-3.5 w-3.5 text-zinc-400"
                              aria-hidden="true"
                            />
                          ) : (
                            <ChevronRight
                              className="h-3.5 w-3.5 text-zinc-400"
                              aria-hidden="true"
                            />
                          )}
                        </button>
                        {showToolSchema && (
                          <div className="border-t border-zinc-800/80 p-4 bg-zinc-950/70">
                            <pre className="text-xs font-mono text-zinc-300 whitespace-pre-wrap overflow-x-auto leading-relaxed">
                              {JSON.stringify(
                                selectedTool.parameters_schema,
                                null,
                                2,
                              )}
                            </pre>
                          </div>
                        )}
                      </section>
                    )}
                </form>
              ) : (
                <div className="h-full flex flex-col items-center justify-center text-center text-zinc-500 py-16">
                  <div className="h-11 w-11 rounded-2xl border border-zinc-800 bg-zinc-900/60 flex items-center justify-center mb-3">
                    <Wrench
                      className="h-5 w-5 text-zinc-500"
                      aria-hidden="true"
                    />
                  </div>
                  <p className="text-xs font-medium text-zinc-300">
                    Select a tool
                  </p>
                  <p className="text-xs text-zinc-500 max-w-xs mt-1">
                    Inspect permissions, allowed roles, and parameter schemas.
                  </p>
                </div>
              ))}

            {/* MCP SERVERS VIEW / EDIT / CREATE */}
            {tab === "mcp" &&
              (editorMode === "create" || selectedMcp ? (
                <form
                  id="mcp-editor-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (isEditing) {
                      void handleSaveMcpDraft();
                    }
                  }}
                  className="max-w-3xl mx-auto space-y-5 pb-4"
                >
                  {/* 1. Unboxed Hero / Identity + Inline Actions */}
                  <div className="space-y-3">
                    <div className="flex flex-col sm:flex-row sm:items-start sm:justify-between gap-3 sm:gap-4">
                      <div className="min-w-0 flex-1 space-y-1.5">
                        <div className="h-7 flex items-center">
                          <span className="text-xs font-mono text-zinc-400 truncate">
                            {(isEditing
                              ? mcpDraft.type
                              : selectedMcp?.config.transport.type) === "stdio"
                              ? "Stdio Subprocess"
                              : "Streamable HTTP"}
                          </span>
                        </div>
                        <div className="min-h-[36px] flex items-center">
                          {editorMode === "create" ? (
                            <>
                              <label
                                htmlFor="mcp-draft-name"
                                className="sr-only"
                              >
                                Server name
                              </label>
                              <input
                                id="mcp-draft-name"
                                type="text"
                                value={mcpDraft.name}
                                onChange={(e) =>
                                  setMcpDraft((prev) => ({
                                    ...prev,
                                    name: e.target.value,
                                  }))
                                }
                                placeholder="e.g. github, postgres, filesystem"
                                className="w-full h-9 rounded-lg border border-zinc-700 bg-zinc-900 px-3 font-mono text-base font-semibold tracking-tight text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                                required
                              />
                            </>
                          ) : (
                            <h2 className="font-mono text-base md:text-lg font-semibold tracking-tight text-zinc-100 leading-snug truncate">
                              {selectedMcp?.config.name}
                            </h2>
                          )}
                        </div>
                      </div>

                      <div
                        className={`${
                          isEditing ? "hidden sm:flex" : "flex"
                        } items-center gap-2 shrink-0 sm:pt-7`}
                      >
                        {isEditing ? (
                          <>
                            <button
                              key="mcp-cancel"
                              type="button"
                              onClick={cancelEditing}
                              className="h-9 px-3.5 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                            >
                              Cancel
                            </button>
                            <button
                              key="mcp-save"
                              type="button"
                              disabled={busyKey === "save-mcp"}
                              onClick={() => void handleSaveMcpDraft()}
                              className="inline-flex items-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                            >
                              {busyKey === "save-mcp" && (
                                <Loader2
                                  className="h-3.5 w-3.5 animate-spin"
                                  aria-hidden="true"
                                />
                              )}
                              {editorMode === "create"
                                ? "Connect Server"
                                : "Save & Reconnect"}
                            </button>
                          </>
                        ) : (
                          selectedMcp && (
                            <>
                              <button
                                key="mcp-reconnect"
                                type="button"
                                disabled={
                                  !selectedMcp.config.enabled ||
                                  busyKey ===
                                    `refresh-mcp-${selectedMcp.config.name}`
                                }
                                title={
                                  !selectedMcp.config.enabled
                                    ? "Enable this server to reconnect"
                                    : undefined
                                }
                                onClick={() =>
                                  void handleRefreshMcp(selectedMcp.config.name)
                                }
                                className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 px-4 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium transition"
                              >
                                <RefreshCw
                                  className={`h-3.5 w-3.5 ${
                                    busyKey ===
                                    `refresh-mcp-${selectedMcp.config.name}`
                                      ? "animate-spin"
                                      : ""
                                  }`}
                                  aria-hidden="true"
                                />
                                Reconnect
                              </button>
                              <button
                                key="mcp-edit"
                                type="button"
                                onClick={() => openEditMcp(selectedMcp)}
                                className="flex-1 sm:flex-none inline-flex items-center justify-center gap-1.5 h-10 px-4 rounded-full border border-zinc-800 bg-zinc-900/70 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
                              >
                                <Pencil
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                                Edit
                              </button>
                              <button
                                key="mcp-delete"
                                type="button"
                                onClick={() =>
                                  setConfirmDeleteMcp(
                                    confirmDeleteMcp === selectedMcp.config.name
                                      ? null
                                      : selectedMcp.config.name,
                                  )
                                }
                                className="inline-flex items-center justify-center h-10 w-10 sm:h-9 sm:w-9 rounded-full border border-zinc-800 bg-zinc-900/70 hover:border-rose-500/40 hover:bg-rose-500/15 text-zinc-400 hover:text-rose-200 transition shrink-0"
                                title="Remove MCP server"
                                aria-label="Remove MCP server"
                              >
                                <Trash2
                                  className="h-3.5 w-3.5"
                                  aria-hidden="true"
                                />
                              </button>
                            </>
                          )
                        )}
                      </div>
                    </div>

                    {!isEditing &&
                      selectedMcp &&
                      confirmDeleteMcp === selectedMcp.config.name && (
                        <div className="rounded-xl border border-rose-500/35 overflow-hidden">
                          <InlineConfirm
                            variant="bar"
                            prompt={`Remove MCP server "${selectedMcp.config.name}"?`}
                            confirmLabel="Confirm Remove"
                            busy={
                              busyKey === `del-mcp-${selectedMcp.config.name}`
                            }
                            onConfirm={() =>
                              void handleDeleteMcp(selectedMcp.config.name)
                            }
                            onCancel={() => setConfirmDeleteMcp(null)}
                          />
                        </div>
                      )}
                  </div>

                  {!isEditing && selectedMcp && !selectedMcp.config.enabled && (
                    <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 px-3.5 py-2.5 text-xs text-zinc-400 flex items-center gap-2">
                      <Info
                        className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                        aria-hidden="true"
                      />
                      <span>
                        Disabled — disconnected and excluded from agent tool
                        schemas until re-enabled.
                      </span>
                    </div>
                  )}

                  {!isEditing &&
                    selectedMcp?.config.enabled &&
                    selectedMcp.status.last_error && (
                      <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-200">
                        {selectedMcp.status.last_error}
                      </div>
                    )}

                  {/* 2. Connection Card (Identical row-by-row skeleton in View & Edit/Create) */}
                  <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3 flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-zinc-400">
                        Connection
                      </span>
                      {editorMode !== "create" && selectedMcp && (
                        <div className="inline-flex items-center gap-2">
                          <span className="text-xs text-zinc-400">
                            {selectedMcp.config.enabled
                              ? "Enabled"
                              : "Disabled"}
                          </span>
                          <Switch
                            checked={selectedMcp.config.enabled}
                            disabled={
                              busyKey ===
                              `toggle-mcp-${selectedMcp.config.name}`
                            }
                            label={`${selectedMcp.config.enabled ? "Disable" : "Enable"} ${selectedMcp.config.name} MCP server`}
                            onChange={() =>
                              void handleToggleMcpEnabled(
                                selectedMcp,
                                !selectedMcp.config.enabled,
                              )
                            }
                          />
                        </div>
                      )}
                    </div>

                    {renderSettingRow(
                      "Transport",
                      <span className="font-mono text-xs font-medium text-zinc-100">
                        {selectedMcp?.config.transport.type === "stdio"
                          ? "Stdio Subprocess"
                          : "Streamable HTTP"}
                      </span>,
                      <SegmentedControl<"stdio" | "http">
                        ariaLabel="MCP transport"
                        size="sm"
                        fullWidth
                        value={mcpDraft.type}
                        onChange={(nextType) =>
                          setMcpDraft((prev) => ({ ...prev, type: nextType }))
                        }
                        options={[
                          { value: "stdio", label: "Stdio" },
                          { value: "http", label: "Streamable HTTP" },
                        ]}
                      />,
                    )}

                    {(isEditing
                      ? mcpDraft.type === "stdio"
                      : selectedMcp?.config.transport.type === "stdio") ? (
                      <>
                        {renderSettingRow(
                          "Command",
                          <span className="font-mono text-xs text-zinc-100 break-all sm:text-right">
                            {selectedMcp?.config.transport.type === "stdio"
                              ? selectedMcp.config.transport.command
                              : "—"}
                          </span>,
                          <input
                            id="mcp-draft-command"
                            type="text"
                            value={mcpDraft.command}
                            onChange={(e) =>
                              setMcpDraft((prev) => ({
                                ...prev,
                                command: e.target.value,
                              }))
                            }
                            placeholder="npx, uvx, python3"
                            className={monoInputClass}
                            required
                          />,
                          "mcp-draft-command",
                        )}

                        {renderSettingRow(
                          "Arguments",
                          <span className="font-mono text-xs text-zinc-200 break-all sm:text-right">
                            {selectedMcp?.config.transport.type === "stdio" &&
                            selectedMcp.config.transport.args?.length
                              ? selectedMcp.config.transport.args.join(" ")
                              : "—"}
                          </span>,
                          <input
                            id="mcp-draft-args"
                            type="text"
                            value={mcpDraft.args}
                            onChange={(e) =>
                              setMcpDraft((prev) => ({
                                ...prev,
                                args: e.target.value,
                              }))
                            }
                            placeholder="-y @modelcontextprotocol/server-filesystem ."
                            className={monoInputClass}
                          />,
                          "mcp-draft-args",
                        )}
                      </>
                    ) : (
                      renderSettingRow(
                        "Endpoint URL",
                        <span className="font-mono text-xs text-zinc-100 break-all sm:text-right">
                          {selectedMcp?.config.transport.type === "http"
                            ? selectedMcp.config.transport.url
                            : "—"}
                        </span>,
                        <input
                          id="mcp-draft-url"
                          type="text"
                          value={mcpDraft.url}
                          onChange={(e) =>
                            setMcpDraft((prev) => ({
                              ...prev,
                              url: e.target.value,
                            }))
                          }
                          placeholder="http://127.0.0.1:8000/mcp"
                          className={monoInputClass}
                          required
                        />,
                        "mcp-draft-url",
                      )
                    )}
                  </section>

                  {/* 3. Exposed Tools Card (Detail view only — hidden while editing/creating) */}
                  {editorMode === "view" && selectedMcp && (
                    <section className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                      <div className="px-4 py-3 flex items-center justify-between gap-2">
                        <span className="text-xs font-semibold text-zinc-400">
                          Exposed Tools
                        </span>
                        <span className="font-mono text-[0.6875rem] text-zinc-500">
                          {selectedMcp.status.tools_count}{" "}
                          {selectedMcp.status.tools_count === 1
                            ? "tool"
                            : "tools"}
                        </span>
                      </div>
                      <div className="p-4">
                        {exposedToolsForSelectedMcp.length > 0 ? (
                          <div className="flex flex-wrap gap-1.5">
                            {exposedToolsForSelectedMcp.map((tool) => (
                              <button
                                key={tool.name}
                                type="button"
                                onClick={() => jumpToTool(tool.name)}
                                className="px-2.5 py-1 rounded-full border border-zinc-800 bg-zinc-950 hover:border-violet-500/45 hover:text-violet-200 font-mono text-xs text-zinc-300 transition"
                              >
                                {tool.name}
                              </button>
                            ))}
                          </div>
                        ) : (
                          <p className="text-xs text-zinc-500">
                            {selectedMcp.status.connected
                              ? "No tools registered from this server yet."
                              : "Reconnect to discover tools exposed by this server."}
                          </p>
                        )}
                      </div>
                    </section>
                  )}
                </form>
              ) : (
                <div className="h-full flex flex-col items-center justify-center text-center py-16 space-y-3">
                  <div className="h-11 w-11 rounded-2xl border border-violet-500/35 bg-violet-500/15 flex items-center justify-center text-violet-300">
                    <Plug className="h-5 w-5" aria-hidden="true" />
                  </div>
                  <div className="space-y-1 max-w-sm">
                    <h3 className="text-sm font-semibold text-zinc-100">
                      No MCP servers connected
                    </h3>
                    <p className="text-xs text-zinc-400 leading-relaxed">
                      Connect any Stdio subprocess or Streamable HTTP MCP server
                      to expose external tools to Symphony agents.
                    </p>
                  </div>
                  <button
                    type="button"
                    onClick={openCreateMcp}
                    className="inline-flex items-center gap-1.5 min-h-10 px-4 py-2 rounded-full text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    Connect MCP Server
                  </button>
                </div>
              ))}
          </div>

          {/* Mobile Sticky Save / Cancel Footer (only visible on < sm when editing/creating) */}
          {isEditing && (
            <div className="sm:hidden border-t border-zinc-800/80 bg-zinc-950/95 backdrop-blur px-4 pt-3 safe-bottom flex items-center gap-2.5 shrink-0">
              <button
                type="button"
                onClick={cancelEditing}
                className="flex-1 h-10 rounded-full border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 text-zinc-200 text-xs font-medium transition"
              >
                Cancel
              </button>
              <button
                type="submit"
                form={activeFormId}
                disabled={activeSaveBusy}
                className="flex-[1.6] inline-flex items-center justify-center gap-1.5 h-10 rounded-full bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-semibold transition"
              >
                {activeSaveBusy && (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                )}
                {editorMode === "create"
                  ? tab === "playbooks"
                    ? "Create Playbook"
                    : tab === "tools"
                      ? "Create Tool"
                      : "Connect Server"
                  : tab === "playbooks" || tab === "tools"
                    ? "Save Changes"
                    : "Save & Reconnect"}
              </button>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}
