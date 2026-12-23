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
  BookOpen,
  ChevronDown,
  ChevronRight,
  Info,
  Loader2,
  Menu,
  PanelLeftClose,
  PanelLeftOpen,
  Plug,
  Plus,
  RefreshCw,
  Search,
  Sparkles,
  Terminal,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import {
  deleteCustomSkill,
  deleteMcpServer,
  getSkill,
  listAgentTools,
  listMcpServers,
  listSkills,
  recordErrorLog,
  refreshMcpServer,
  saveCustomSkill,
  setSkillEnabled,
  setToolEnabled,
  upsertMcpServer,
} from "../api";
import type {
  AgentToolDefinition,
  McpServerView,
  McpTransport,
  SkillDocument,
  SkillSummary,
  ToolPermission,
} from "../types";
import { MarkdownContent } from "./MarkdownContent";
import { MetaTag, StatusDot, StatusPill, type SemanticTone } from "./ui/Badge";
import { InlineConfirm } from "./ui/InlineConfirm";
import { SegmentedControl } from "./ui/SegmentedControl";
import { Switch } from "./ui/Switch";
import { useToast } from "./ui/Toast";

type SkillsTab = "playbooks" | "tools" | "mcp";
type McpStatusFilter = "all" | "connected" | "offline";

const INTELLIGENCE_RAIL_WIDTH_KEY = "symphony.intelligenceRailWidth";
const INTELLIGENCE_RAIL_OPEN_KEY = "symphony.intelligenceRailOpen";
const RAIL_DEFAULT_WIDTH = 264;
const RAIL_MIN_WIDTH = 200;
const RAIL_MAX_WIDTH = 480;
const MAIN_COLUMN_MIN_WIDTH = 360;
const RAIL_KEYBOARD_STEP = 16;

const TOOL_PERMISSION_BADGE_STYLES: Record<ToolPermission, string> = {
  read: "bg-emerald-500/15 text-emerald-300",
  write: "bg-amber-500/15 text-amber-300",
  execute: "bg-amber-500/15 text-amber-300",
  delete: "bg-rose-500/15 text-rose-300",
  network: "bg-violet-500/15 text-violet-300",
  external: "bg-violet-500/15 text-violet-300",
};

const SCOPED_TOOL_NAMES = new Set(["file", "git", "run_shell", "memory"]);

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

const DEFAULT_NEW_SKILL_TEMPLATE = `---
name: my-custom-skill
description: Describe when agents should load and follow this playbook.
domain: custom
roles: [conductor, researcher, coder, verifier]
tools: [grep_search, file, run_shell]
auto_match: [custom]
---
# Workflow

1. Inspect the relevant files using \`grep_search\` and \`file\` (\`action: "read"\`).
2. Apply minimal, surgical edits using \`file\` (\`action: "edit"\`).
3. Verify tests and linters with \`run_shell\`.
`;

const DOMAIN_LABELS: Record<string, string> = {
  core_engineering: "Core",
  language_stack: "Languages",
  quality_security: "Security & Quality",
  git_docs_ops: "Git & Ops",
  custom: "Custom",
};

function formatDomainLabel(domain: string): string {
  if (DOMAIN_LABELS[domain]) return DOMAIN_LABELS[domain];
  return domain
    .split(/[_-]+/)
    .filter(Boolean)
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join(" ");
}

function formatTransportSummary(transport: McpTransport): string {
  if (transport.type === "stdio") {
    const args = transport.args?.length ? ` ${transport.args.join(" ")}` : "";
    return `${transport.command}${args}`;
  }
  return transport.url;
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

function getToolPermissions(tool: AgentToolDefinition): ToolPermission[] {
  if (tool.permissions && tool.permissions.length > 0) {
    return tool.permissions;
  }
  return [tool.read_only ? "read" : "write"];
}

function getToolDotTone(tool: AgentToolDefinition): SemanticTone {
  if (tool.enabled === false) return "neutral";
  if (SCOPED_TOOL_NAMES.has(tool.name) || tool.mcp_server) return "violet";
  const perms = getToolPermissions(tool);
  if (perms.includes("delete")) return "rose";
  if (perms.includes("write") || perms.includes("execute")) return "amber";
  if (perms.includes("read")) return "emerald";
  return "violet";
}

function PlaybookSwitch({
  checked,
  disabled,
  label,
  compact = false,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  compact?: boolean;
  onChange: () => void;
}) {
  return (
    <Switch
      checked={checked}
      disabled={disabled}
      label={label}
      size={compact ? "sm" : "md"}
      onChange={onChange}
    />
  );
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

  const [mcpServers, setMcpServers] = useState<McpServerView[]>([]);
  const [selectedMcpName, setSelectedMcpName] = useState<string | null>(null);

  // Studio rail state (mirrors AutomateView / PermissionsView)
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
  const [collapsedDomains, setCollapsedDomains] = useState<
    Record<string, boolean>
  >({});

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

  // Create custom skill sheet state
  const [showNewSkill, setShowNewSkill] = useState(false);
  const [newSkillName, setNewSkillName] = useState("my-custom-skill");
  const [newSkillBody, setNewSkillBody] = useState(DEFAULT_NEW_SKILL_TEMPLATE);

  // Add MCP server sheet state
  const [showAddMcp, setShowAddMcp] = useState(false);
  const [mcpName, setMcpName] = useState("");
  const [mcpType, setMcpType] = useState<"stdio" | "http">("stdio");
  const [mcpCommand, setMcpCommand] = useState("npx");
  const [mcpArgs, setMcpArgs] = useState(
    "-y @modelcontextprotocol/server-filesystem .",
  );
  const [mcpUrl, setMcpUrl] = useState("http://127.0.0.1:8000/mcp");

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

  // Close open sheets on Escape
  useEffect(() => {
    if (!showNewSkill && !showAddMcp) return;
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setShowNewSkill(false);
        setShowAddMcp(false);
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [showNewSkill, showAddMcp]);

  const availableDomains = useMemo(() => {
    const seen = new Set<string>();
    const ordered: string[] = [];
    for (const sk of skills) {
      if (sk.domain && !seen.has(sk.domain)) {
        seen.add(sk.domain);
        ordered.push(sk.domain);
      }
    }
    return ordered;
  }, [skills]);

  const availableToolCategories = useMemo(() => {
    const seen = new Set<string>();
    const ordered: string[] = [];
    for (const tool of tools) {
      if (tool.category && !seen.has(tool.category)) {
        seen.add(tool.category);
        ordered.push(tool.category);
      }
    }
    return ordered;
  }, [tools]);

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

  const filteredSkills = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return skills.filter((s) => {
      if (domainFilter !== "all" && s.domain !== domainFilter) return false;
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q) ||
        s.domain.toLowerCase().includes(q)
      );
    });
  }, [skills, searchQuery, domainFilter]);

  const groupedSkills = useMemo(() => {
    const byDomain = new Map<string, SkillSummary[]>();
    for (const sk of filteredSkills) {
      const key = sk.domain || "custom";
      const list = byDomain.get(key);
      if (list) list.push(sk);
      else byDomain.set(key, [sk]);
    }
    return Array.from(byDomain.entries()).map(([domain, items]) => ({
      domain,
      label: formatDomainLabel(domain),
      items,
    }));
  }, [filteredSkills]);

  const filteredTools = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return tools.filter((t) => {
      if (toolCategoryFilter !== "all" && t.category !== toolCategoryFilter) {
        return false;
      }
      if (!q) return true;
      return (
        t.name.toLowerCase().includes(q) ||
        t.description.toLowerCase().includes(q) ||
        t.category.toLowerCase().includes(q) ||
        (t.mcp_server?.toLowerCase().includes(q) ?? false)
      );
    });
  }, [tools, searchQuery, toolCategoryFilter]);

  const filteredMcpServers = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return mcpServers.filter(({ config, status }) => {
      if (mcpStatusFilter === "connected" && !status.connected) return false;
      if (mcpStatusFilter === "offline" && status.connected) return false;
      if (!q) return true;
      return (
        config.name.toLowerCase().includes(q) ||
        config.transport.type.toLowerCase().includes(q) ||
        formatTransportSummary(config.transport).toLowerCase().includes(q)
      );
    });
  }, [mcpServers, searchQuery, mcpStatusFilter]);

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
    if (!selectedSkill && skills.length > 0 && !loadingSkillName) {
      void handleSelectSkill(skills[0].name, false);
    }
  }, [skills, selectedSkill, loadingSkillName, handleSelectSkill]);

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

  async function handleSaveCustomSkill() {
    setBusyKey("save-skill");
    setError(null);
    setNotice(null);
    try {
      const saved = await saveCustomSkill(
        daemonPort,
        newSkillName,
        newSkillBody,
      );
      setNotice(`Saved custom skill "${saved.name}".`);
      setShowNewSkill(false);
      setTab("playbooks");
      setSelectedSkill(saved);
      setMobileDetailOpen(true);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to save skill");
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
      setNotice(`Deleted custom skill "${name}".`);
      await loadAll();
    } catch (e) {
      reportError(e, "Failed to delete skill");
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

  async function handleAddMcpServer() {
    if (!mcpName.trim()) {
      setError("Enter a unique name for the MCP server.");
      return;
    }
    setBusyKey("add-mcp");
    setError(null);
    setNotice(null);
    try {
      const transport: McpTransport =
        mcpType === "stdio"
          ? {
              type: "stdio",
              command: mcpCommand.trim(),
              args: mcpArgs.trim().split(/\s+/).filter(Boolean),
            }
          : {
              type: "http",
              url: mcpUrl.trim(),
            };
      const view = await upsertMcpServer(
        daemonPort,
        mcpName.trim(),
        transport,
        true,
      );
      setMcpName("");
      setShowAddMcp(false);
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
      reportError(e, "Failed to add MCP server");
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
    setMobileDetailOpen(false);
    setConfirmDeleteSkill(null);
    setConfirmDeleteMcp(null);
    setShowToolSchema(false);
  }

  function jumpToTool(toolName: string) {
    const exists = tools.some((t) => t.name === toolName);
    if (!exists) return;
    setTab("tools");
    setSearchQuery("");
    setToolCategoryFilter("all");
    setSelectedToolName(toolName);
    setShowToolSchema(false);
    setMobileDetailOpen(true);
  }

  function jumpToPlaybook(skillName: string) {
    setTab("playbooks");
    setSearchQuery("");
    setDomainFilter("all");
    void handleSelectSkill(skillName, true);
  }

  function toggleDomainGroup(domain: string) {
    setCollapsedDomains((prev) => ({ ...prev, [domain]: !prev[domain] }));
  }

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

  const renderRail = (variant: "desktop" | "mobile") => {
    const isMobile = variant === "mobile";

    const modeTabs: ReadonlyArray<{
      id: SkillsTab;
      label: string;
      count: number;
    }> = [
      { id: "playbooks", label: "Playbooks", count: skills.length },
      { id: "tools", label: "Tools", count: tools.length },
      { id: "mcp", label: "MCP", count: mcpServers.length },
    ];

    return (
      <div className="flex flex-col flex-1 min-h-0">
        {/* Rail Top: Mode Switcher + Search/Action + Filter Chips */}
        <div
          className={`${
            isMobile ? "px-3 pt-3 pb-2" : "px-2.5 pt-2.5 pb-2"
          } space-y-2 shrink-0 border-b border-zinc-800/70`}
        >
          {/* Compact 3-way Mode Switcher */}
          <SegmentedControl
            size="sm"
            fullWidth
            ariaLabel="Intelligence sections"
            value={tab}
            onChange={handleTabChange}
            options={modeTabs.map((item) => ({
              value: item.id,
              label: item.label,
              badge: item.count,
            }))}
          />

          {/* Search + Contextual Primary Action (Desktop) */}
          <div className="flex items-center gap-1.5">
            <div className="relative flex-1 min-w-0 flex items-center">
              <label
                htmlFor={`intelligence-filter-${variant}`}
                className="sr-only"
              >
                Filter {tab}
              </label>
              <Search
                className="h-3.5 w-3.5 text-zinc-500 absolute left-3 pointer-events-none"
                aria-hidden="true"
              />
              <input
                id={`intelligence-filter-${variant}`}
                type="text"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={
                  tab === "mcp" ? "Filter MCP servers…" : `Filter ${tab}…`
                }
                className={`w-full min-w-0 rounded-full border border-zinc-800 bg-zinc-950/80 pl-8 pr-7 ${
                  isMobile ? "h-9" : "h-8"
                } text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30 transition`}
              />
              {searchQuery && (
                <button
                  type="button"
                  onClick={() => setSearchQuery("")}
                  aria-label="Clear filter"
                  className="absolute right-2.5 p-0.5 rounded-full text-zinc-500 hover:text-zinc-200 transition"
                >
                  <X className="h-3.5 w-3.5" aria-hidden="true" />
                </button>
              )}
            </div>

            {!isMobile && tab === "playbooks" && (
              <button
                type="button"
                onClick={() => setShowNewSkill(true)}
                className="inline-flex items-center gap-1 h-8 px-3 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                title="New SKILL.md playbook"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                <span>New</span>
              </button>
            )}

            {!isMobile && tab === "mcp" && (
              <button
                type="button"
                onClick={() => setShowAddMcp(true)}
                className="inline-flex items-center gap-1 h-8 px-3 rounded-full bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                title="Connect MCP server"
              >
                <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Connect</span>
              </button>
            )}
          </div>

          {/* Domain / Category / Status Filter Chips */}
          {tab === "playbooks" && availableDomains.length > 1 && (
            <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
              <button
                type="button"
                onClick={() => setDomainFilter("all")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                  domainFilter === "all"
                    ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                    : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                <span>All</span>
                <span className="font-mono text-[0.625rem] opacity-80">
                  {skills.length}
                </span>
              </button>
              {availableDomains.map((domain) => {
                const count = skills.filter((s) => s.domain === domain).length;
                const active = domainFilter === domain;
                return (
                  <button
                    key={domain}
                    type="button"
                    onClick={() => setDomainFilter(domain)}
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                      active
                        ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                        : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                    }`}
                  >
                    <span>{formatDomainLabel(domain)}</span>
                    <span className="font-mono text-[0.625rem] opacity-80">
                      {count}
                    </span>
                  </button>
                );
              })}
            </div>
          )}

          {tab === "tools" && availableToolCategories.length > 1 && (
            <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
              <button
                type="button"
                onClick={() => setToolCategoryFilter("all")}
                className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                  toolCategoryFilter === "all"
                    ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                    : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                <span>All</span>
                <span className="font-mono text-[0.625rem] opacity-80">
                  {tools.length}
                </span>
              </button>
              {availableToolCategories.map((cat) => {
                const count = tools.filter((t) => t.category === cat).length;
                const active = toolCategoryFilter === cat;
                return (
                  <button
                    key={cat}
                    type="button"
                    onClick={() => setToolCategoryFilter(cat)}
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium capitalize border transition shrink-0 ${
                      active
                        ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                        : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                    }`}
                  >
                    <span>{cat}</span>
                    <span className="font-mono text-[0.625rem] opacity-80">
                      {count}
                    </span>
                  </button>
                );
              })}
            </div>
          )}

          {tab === "mcp" && mcpServers.length > 0 && (
            <div className="flex items-center gap-1 overflow-x-auto no-scrollbar">
              {(
                [
                  { id: "all", label: "All", count: mcpServers.length },
                  {
                    id: "connected",
                    label: "Connected",
                    count: connectedMcpCount,
                  },
                  {
                    id: "offline",
                    label: "Offline",
                    count: Math.max(0, mcpServers.length - connectedMcpCount),
                  },
                ] as const
              ).map((chip) => {
                const active = mcpStatusFilter === chip.id;
                return (
                  <button
                    key={chip.id}
                    type="button"
                    onClick={() => setMcpStatusFilter(chip.id)}
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-medium border transition shrink-0 ${
                      active
                        ? "bg-violet-500/20 border-violet-400/35 text-violet-200"
                        : "bg-zinc-900/60 border-zinc-800 text-zinc-400 hover:text-zinc-200"
                    }`}
                  >
                    <span>{chip.label}</span>
                    <span className="font-mono text-[0.625rem] opacity-80">
                      {chip.count}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </div>

        {/* Scrollable Rail List */}
        <div
          className={`flex-1 overflow-y-auto min-h-0 ${
            isMobile ? "px-3 py-3 space-y-3" : "px-2.5 py-2 space-y-3"
          }`}
        >
          {/* PLAYBOOKS LIST */}
          {tab === "playbooks" &&
            (filteredSkills.length === 0 ? (
              <div className="p-6 text-center space-y-2">
                <p className="text-xs text-zinc-500">
                  No playbooks match your filter.
                </p>
                {(searchQuery || domainFilter !== "all") && (
                  <button
                    type="button"
                    onClick={() => {
                      setSearchQuery("");
                      setDomainFilter("all");
                    }}
                    className="text-xs font-medium text-violet-300 hover:text-violet-200"
                  >
                    Reset filters
                  </button>
                )}
              </div>
            ) : (
              groupedSkills.map(({ domain, label, items }) => {
                const isCollapsed = Boolean(collapsedDomains[domain]);
                return (
                  <div key={domain} className="space-y-0.5">
                    <button
                      type="button"
                      onClick={() => toggleDomainGroup(domain)}
                      aria-expanded={!isCollapsed}
                      className="w-full flex items-center gap-1.5 px-1.5 py-1 rounded-lg hover:bg-zinc-800/40 text-left transition"
                    >
                      {isCollapsed ? (
                        <ChevronRight
                          className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                          aria-hidden="true"
                        />
                      ) : (
                        <ChevronDown
                          className="h-3.5 w-3.5 text-zinc-500 shrink-0"
                          aria-hidden="true"
                        />
                      )}
                      <span className="text-xs font-semibold text-zinc-200 truncate">
                        {label}
                      </span>
                      <span className="text-[0.6875rem] font-mono text-zinc-500 shrink-0">
                        {items.length}
                      </span>
                    </button>

                    {!isCollapsed && (
                      <div className="pl-2 space-y-0.5">
                        {items.map((sk) => {
                          const isSelected =
                            !isMobile && selectedSkill?.name === sk.name;
                          const isLoadingThis = loadingSkillName === sk.name;
                          const isTogglingThis =
                            busyKey === `toggle-skill-${sk.name}`;
                          return (
                            <div
                              key={sk.name}
                              onClick={() =>
                                void handleSelectSkill(sk.name, isMobile)
                              }
                              className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
                                isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                              } ${
                                isSelected
                                  ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
                                  : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
                              } ${!sk.enabled ? "opacity-65" : ""}`}
                            >
                              <div className="flex items-start gap-2 min-w-0 flex-1">
                                <span className="pt-1.5 inline-flex shrink-0">
                                  <StatusDot
                                    tone={sk.enabled ? "emerald" : "neutral"}
                                    className={
                                      !sk.enabled ? "text-zinc-600" : ""
                                    }
                                  />
                                </span>
                                <div className="min-w-0 flex-1">
                                  <div className="flex items-center gap-1.5 min-w-0">
                                    <span className="font-mono text-xs font-medium text-zinc-100 truncate">
                                      {sk.name}
                                    </span>
                                    {sk.scope === "global" && (
                                      <MetaTag tone="violet">custom</MetaTag>
                                    )}
                                  </div>
                                  <div className="text-[0.6875rem] text-zinc-500 truncate mt-0.5 leading-tight">
                                    {sk.description}
                                  </div>
                                </div>
                              </div>

                              <div
                                className="flex items-center gap-1.5 shrink-0"
                                onClick={(e) => e.stopPropagation()}
                              >
                                <PlaybookSwitch
                                  compact
                                  checked={sk.enabled}
                                  disabled={isTogglingThis}
                                  label={`${sk.enabled ? "Disable" : "Enable"} ${sk.name} playbook`}
                                  onChange={() =>
                                    void handleToggleSkillEnabled(
                                      sk.name,
                                      !sk.enabled,
                                    )
                                  }
                                />
                                {isMobile &&
                                  (isLoadingThis ? (
                                    <Loader2
                                      className="h-3.5 w-3.5 animate-spin text-violet-400 shrink-0"
                                      aria-hidden="true"
                                    />
                                  ) : (
                                    <ChevronRight
                                      className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                                      aria-hidden="true"
                                    />
                                  ))}
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })
            ))}

          {/* TOOLS LIST */}
          {tab === "tools" &&
            (filteredTools.length === 0 ? (
              <div className="p-6 text-center space-y-2">
                <p className="text-xs text-zinc-500">
                  No tools match your filter.
                </p>
                {(searchQuery || toolCategoryFilter !== "all") && (
                  <button
                    type="button"
                    onClick={() => {
                      setSearchQuery("");
                      setToolCategoryFilter("all");
                    }}
                    className="text-xs font-medium text-violet-300 hover:text-violet-200"
                  >
                    Reset filters
                  </button>
                )}
              </div>
            ) : (
              <div className="space-y-0.5">
                {filteredTools.map((tool) => {
                  const isSelected =
                    !isMobile && selectedToolName === tool.name;
                  const isScoped = SCOPED_TOOL_NAMES.has(tool.name);
                  const primaryPerm = getToolPermissions(tool)[0];
                  const isEnabled = tool.enabled !== false;
                  const isBuiltin = !tool.mcp_server;
                  const isTogglingThis = busyKey === `toggle-tool-${tool.name}`;
                  return (
                    <div
                      key={tool.name}
                      onClick={() => {
                        setSelectedToolName(tool.name);
                        setShowToolSchema(false);
                        if (isMobile) setMobileDetailOpen(true);
                      }}
                      className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
                        isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                      } ${
                        isSelected
                          ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
                          : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
                      } ${!isEnabled ? "opacity-65" : ""}`}
                    >
                      <div className="flex items-start gap-2 min-w-0 flex-1">
                        <span className="pt-1.5 inline-flex shrink-0">
                          <StatusDot
                            tone={getToolDotTone(tool)}
                            className={!isEnabled ? "text-zinc-600" : ""}
                          />
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <span className="font-mono text-xs font-medium text-zinc-100 truncate">
                              {tool.name}
                            </span>
                            {isScoped ? (
                              <span className="px-1.5 py-0.5 rounded-md text-[0.625rem] bg-violet-500/15 text-violet-300 shrink-0">
                                scoped
                              </span>
                            ) : (
                              <span
                                className={`px-1.5 py-0.5 rounded-md text-[0.625rem] shrink-0 ${
                                  TOOL_PERMISSION_BADGE_STYLES[primaryPerm] ??
                                  "bg-zinc-800 text-zinc-300"
                                }`}
                              >
                                {primaryPerm}
                              </span>
                            )}
                          </div>
                          <div className="text-[0.6875rem] font-mono text-zinc-500 truncate mt-0.5 leading-tight">
                            {tool.category} · {tool.allowed_roles.length}{" "}
                            {tool.allowed_roles.length === 1 ? "role" : "roles"}
                            {tool.mcp_server ? ` · mcp:${tool.mcp_server}` : ""}
                          </div>
                        </div>
                      </div>
                      <div
                        className="flex items-center gap-1.5 shrink-0"
                        onClick={(e) => e.stopPropagation()}
                      >
                        {isBuiltin && (
                          <PlaybookSwitch
                            compact
                            checked={isEnabled}
                            disabled={isTogglingThis}
                            label={`${isEnabled ? "Disable" : "Enable"} ${tool.name} tool`}
                            onChange={() =>
                              void handleToggleToolEnabled(
                                tool.name,
                                !isEnabled,
                              )
                            }
                          />
                        )}
                        {isMobile && (
                          <ChevronRight
                            className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                            aria-hidden="true"
                          />
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            ))}

          {/* MCP SERVERS LIST */}
          {tab === "mcp" &&
            (mcpServers.length === 0 ? (
              <div className="p-6 text-center space-y-2.5">
                <Plug
                  className="h-6 w-6 mx-auto text-zinc-600"
                  aria-hidden="true"
                />
                <p className="text-xs text-zinc-400">
                  No MCP servers configured yet.
                </p>
                <button
                  type="button"
                  onClick={() => setShowAddMcp(true)}
                  className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
                >
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                  Connect Server
                </button>
              </div>
            ) : filteredMcpServers.length === 0 ? (
              <div className="p-6 text-center space-y-2">
                <p className="text-xs text-zinc-500">
                  No MCP servers match your filter.
                </p>
                <button
                  type="button"
                  onClick={() => {
                    setSearchQuery("");
                    setMcpStatusFilter("all");
                  }}
                  className="text-xs font-medium text-violet-300 hover:text-violet-200"
                >
                  Reset filters
                </button>
              </div>
            ) : (
              <div className="space-y-0.5">
                {filteredMcpServers.map(({ config, status }) => {
                  const isSelected =
                    !isMobile && selectedMcpName === config.name;
                  return (
                    <div
                      key={config.name}
                      onClick={() => {
                        setSelectedMcpName(config.name);
                        setConfirmDeleteMcp(null);
                        if (isMobile) setMobileDetailOpen(true);
                      }}
                      className={`group flex items-center justify-between gap-2 rounded-xl border cursor-pointer transition ${
                        isMobile ? "px-3 py-2.5" : "px-2.5 py-2"
                      } ${
                        isSelected
                          ? "bg-violet-500/15 border-violet-500/30 text-violet-100 font-medium"
                          : "border-transparent text-zinc-300 hover:bg-zinc-800/50"
                      }`}
                    >
                      <div className="flex items-start gap-2 min-w-0 flex-1">
                        <span className="pt-1.5 inline-flex shrink-0">
                          <StatusDot
                            tone={status.connected ? "emerald" : "rose"}
                          />
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center justify-between gap-1.5">
                            <span className="font-mono text-xs font-medium text-zinc-100 truncate">
                              {config.name}
                            </span>
                            <MetaTag mono>{config.transport.type}</MetaTag>
                          </div>
                          <div className="text-[0.6875rem] font-mono text-zinc-500 truncate mt-0.5 leading-tight">
                            {status.connected
                              ? `${status.tools_count} ${
                                  status.tools_count === 1 ? "tool" : "tools"
                                } ready`
                              : "Disconnected"}
                          </div>
                        </div>
                      </div>
                      {isMobile && (
                        <ChevronRight
                          className="h-3.5 w-3.5 text-zinc-600 shrink-0"
                          aria-hidden="true"
                        />
                      )}
                    </div>
                  );
                })}
              </div>
            ))}
        </div>

        {/* Compact Rail Footer */}
        <div className="px-3 py-2 border-t border-zinc-800/80 bg-zinc-950/60 flex items-center justify-between gap-2 shrink-0 safe-bottom md:pb-2">
          <div className="min-w-0 truncate text-[0.6875rem] font-mono tabular-nums text-zinc-400">
            {tab === "playbooks" ? (
              <>
                <span className="text-zinc-200">
                  {enabledSkillsCount}/{skills.length}
                </span>{" "}
                active
              </>
            ) : tab === "tools" ? (
              <>
                <span className="text-zinc-200">
                  {enabledToolsCount}/{tools.length}
                </span>{" "}
                active
              </>
            ) : (
              <>
                <span className="text-zinc-200">
                  {connectedMcpCount}/{mcpServers.length}
                </span>{" "}
                connected
              </>
            )}
          </div>
          <button
            type="button"
            onClick={() => void loadAll()}
            disabled={loading}
            className="inline-flex items-center justify-center h-6 w-6 rounded-md text-zinc-500 hover:text-zinc-200 hover:bg-zinc-800/70 transition shrink-0 disabled:opacity-50"
            title="Refresh intelligence data"
            aria-label="Refresh intelligence data"
          >
            <RefreshCw
              className={`h-3 w-3 ${loading ? "animate-spin" : ""}`}
              aria-hidden="true"
            />
          </button>
        </div>
      </div>
    );
  };

  // Current detail header metadata
  const activeDetailTitle =
    tab === "playbooks"
      ? (selectedSkill?.name ?? "Playbooks")
      : tab === "tools"
        ? (selectedTool?.name ?? "Tools")
        : (selectedMcp?.config.name ?? "MCP Servers");

  const activeMobileDetailSubtitle =
    tab === "playbooks"
      ? selectedSkill
        ? `${formatDomainLabel(selectedSkill.domain)} · ${selectedSkill.enabled ? "Enabled" : "Disabled"}`
        : "Playbooks"
      : tab === "tools"
        ? selectedTool
          ? `${selectedTool.category} · ${selectedTool.allowed_roles.length} ${selectedTool.allowed_roles.length === 1 ? "role" : "roles"}`
          : "Tools"
        : selectedMcp
          ? `${selectedMcp.config.transport.type} · ${
              selectedMcp.status.connected
                ? `${selectedMcp.status.tools_count} tools`
                : "Offline"
            }`
          : "MCP Servers";

  const activeMobileDotTone: SemanticTone =
    tab === "playbooks"
      ? selectedSkill?.enabled
        ? "emerald"
        : "neutral"
      : tab === "tools"
        ? selectedTool
          ? getToolDotTone(selectedTool)
          : "neutral"
        : selectedMcp?.status.connected
          ? "emerald"
          : "rose";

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
        {!mobileDetailOpen && (
          <div className="lg:hidden flex-1 flex flex-col min-w-0 min-h-0 bg-zinc-950">
            <header className="safe-top md:pt-2.5 pb-2.5 px-3 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur flex items-center justify-between gap-2 shrink-0">
              <div className="flex items-center gap-2.5 min-w-0 flex-1">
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
                {tab === "playbooks" && (
                  <button
                    type="button"
                    onClick={() => setShowNewSkill(true)}
                    className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                    title="New SKILL.md playbook"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>New</span>
                  </button>
                )}
                {tab === "mcp" && (
                  <button
                    type="button"
                    onClick={() => setShowAddMcp(true)}
                    className="inline-flex items-center gap-1.5 h-9 px-3 rounded-xl bg-violet-600 hover:bg-violet-500 text-white text-xs font-medium shrink-0 transition"
                    title="Connect MCP server"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Connect</span>
                  </button>
                )}
              </div>
            </header>

            {renderRail("mobile")}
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
              onClick={() => {
                setMobileDetailOpen(false);
                setConfirmDeleteSkill(null);
                setConfirmDeleteMcp(null);
              }}
              aria-label="Back to intelligence list"
              className="h-9 w-9 rounded-xl border border-zinc-800 bg-zinc-900/80 text-zinc-200 hover:text-zinc-50 flex items-center justify-center shrink-0 transition"
            >
              <ArrowLeft className="h-4 w-4" aria-hidden="true" />
            </button>

            <div className="flex-1 min-w-0 px-0.5">
              <div className="flex items-center gap-1.5 min-w-0">
                <span className="font-mono text-sm font-semibold text-zinc-100 truncate leading-tight">
                  {activeDetailTitle}
                </span>
                <StatusDot tone={activeMobileDotTone} />
              </div>
              <div className="text-[0.6875rem] font-mono text-zinc-400 truncate leading-tight mt-0.5">
                {activeMobileDetailSubtitle}
              </div>
            </div>

            <div className="flex items-center gap-1.5 shrink-0">
              {renderComputePill()}
            </div>
          </header>

          {/* Desktop Quiet Single-Line Breadcrumb Header */}
          <header className="hidden lg:flex items-center justify-between gap-3 h-12 px-4 border-b border-zinc-800/70 bg-zinc-950 shrink-0">
            <div className="flex items-center gap-2.5 min-w-0 flex-1">
              <button
                type="button"
                onClick={() => setRailOpen((prev) => !prev)}
                title={
                  railOpen ? "Hide intelligence rail" : "Show intelligence rail"
                }
                aria-label={
                  railOpen ? "Hide intelligence rail" : "Show intelligence rail"
                }
                className="h-7 w-7 rounded-lg border border-transparent hover:border-zinc-800 hover:bg-zinc-900 text-zinc-400 hover:text-zinc-100 flex items-center justify-center shrink-0 transition"
              >
                {railOpen ? (
                  <PanelLeftClose className="h-3.5 w-3.5" aria-hidden="true" />
                ) : (
                  <PanelLeftOpen className="h-3.5 w-3.5" aria-hidden="true" />
                )}
              </button>

              <span className="inline-flex items-center gap-1.5 text-xs text-zinc-400 shrink-0">
                <Sparkles
                  className="h-3.5 w-3.5 text-violet-400"
                  aria-hidden="true"
                />
                <span>Intelligence</span>
              </span>
              <span className="text-zinc-600 text-xs shrink-0">/</span>

              <h1 className="font-mono text-sm font-semibold text-zinc-100 truncate">
                {activeDetailTitle}
              </h1>

              {tab === "playbooks" && selectedSkill && (
                <StatusPill
                  tone={selectedSkill.enabled ? "emerald" : "neutral"}
                  dotColor={
                    selectedSkill.enabled ? "bg-emerald-400" : undefined
                  }
                  mono
                >
                  {selectedSkill.enabled ? "Enabled" : "Disabled"}
                </StatusPill>
              )}

              {tab === "tools" && selectedTool && (
                <StatusPill
                  tone={getToolDotTone(selectedTool)}
                  dotColor={
                    getToolDotTone(selectedTool) === "emerald"
                      ? "bg-emerald-400"
                      : getToolDotTone(selectedTool) === "amber"
                        ? "bg-amber-400"
                        : getToolDotTone(selectedTool) === "rose"
                          ? "bg-rose-400"
                          : "bg-violet-400"
                  }
                  mono
                >
                  {SCOPED_TOOL_NAMES.has(selectedTool.name)
                    ? "Scoped"
                    : getToolPermissions(selectedTool).join(" · ")}
                </StatusPill>
              )}

              {tab === "mcp" && selectedMcp && (
                <StatusPill
                  tone={selectedMcp.status.connected ? "emerald" : "rose"}
                  dotColor={
                    selectedMcp.status.connected
                      ? "bg-emerald-400"
                      : "bg-rose-400"
                  }
                  mono
                >
                  {selectedMcp.status.connected ? "Connected" : "Offline"}
                </StatusPill>
              )}
            </div>

            {/* Contextual Desktop Header Actions */}
            <div className="flex items-center gap-2 shrink-0">
              {tab === "playbooks" &&
                selectedSkill &&
                selectedSkill.scope === "global" &&
                (confirmDeleteSkill === selectedSkill.name ? (
                  <InlineConfirm
                    confirmLabel="Confirm"
                    busy={busyKey === `del-skill-${selectedSkill.name}`}
                    onConfirm={() => void handleDeleteSkill(selectedSkill.name)}
                    onCancel={() => setConfirmDeleteSkill(null)}
                  />
                ) : (
                  <button
                    type="button"
                    onClick={() => setConfirmDeleteSkill(selectedSkill.name)}
                    className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-rose-300 border border-rose-500/30 hover:bg-rose-500/10 transition"
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    Delete
                  </button>
                ))}

              {tab === "tools" && selectedTool && (
                <>
                  <MetaTag mono>{selectedTool.category}</MetaTag>
                  {selectedTool.requires_code_exec && (
                    <MetaTag tone="amber">
                      <Terminal className="h-3 w-3" aria-hidden="true" />
                      code-exec
                    </MetaTag>
                  )}
                </>
              )}

              {tab === "mcp" && selectedMcp && (
                <>
                  <button
                    type="button"
                    onClick={() =>
                      void handleRefreshMcp(selectedMcp.config.name)
                    }
                    disabled={
                      busyKey === `refresh-mcp-${selectedMcp.config.name}`
                    }
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs font-medium border border-zinc-700 text-zinc-200 hover:bg-zinc-800 transition disabled:opacity-50"
                  >
                    <RefreshCw
                      className={`h-3.5 w-3.5 ${
                        busyKey === `refresh-mcp-${selectedMcp.config.name}`
                          ? "animate-spin"
                          : ""
                      }`}
                      aria-hidden="true"
                    />
                    Reconnect
                  </button>
                  {confirmDeleteMcp === selectedMcp.config.name ? (
                    <InlineConfirm
                      confirmLabel="Confirm"
                      busy={busyKey === `del-mcp-${selectedMcp.config.name}`}
                      onConfirm={() =>
                        void handleDeleteMcp(selectedMcp.config.name)
                      }
                      onCancel={() => setConfirmDeleteMcp(null)}
                    />
                  ) : (
                    <button
                      type="button"
                      onClick={() =>
                        setConfirmDeleteMcp(selectedMcp.config.name)
                      }
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs text-rose-300 border border-rose-500/30 hover:bg-rose-500/10 transition"
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                      Remove
                    </button>
                  )}
                </>
              )}
            </div>
          </header>

          {/* Scrollable Detail Canvas */}
          <div className="flex-1 overflow-y-auto px-4 sm:px-6 py-5 safe-bottom">
            {/* PLAYBOOK DETAIL */}
            {tab === "playbooks" &&
              (selectedSkill ? (
                <div className="max-w-3xl mx-auto space-y-5">
                  {/* Inline Playbook Controls Row */}
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 flex-wrap">
                      <MetaTag>{formatDomainLabel(selectedSkill.domain)}</MetaTag>
                      <MetaTag
                        tone={
                          selectedSkill.scope === "global"
                            ? "violet"
                            : "neutral"
                        }
                      >
                        {selectedSkill.scope === "global"
                          ? "custom"
                          : selectedSkill.scope}
                      </MetaTag>
                    </div>
                    <div className="flex items-center gap-2.5 shrink-0">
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
                      <div className="inline-flex items-center gap-2 pl-2.5 border-l border-zinc-800">
                        <span className="text-xs text-zinc-400">
                          {selectedSkill.enabled ? "Enabled" : "Disabled"}
                        </span>
                        <PlaybookSwitch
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
                    </div>
                  </div>

                  {/* Quiet Metadata Strip */}
                  <div className="rounded-xl border border-zinc-800 bg-zinc-900/35 px-4 py-3 space-y-2.5">
                    <p className="text-xs text-zinc-300 leading-relaxed">
                      {selectedSkill.description}
                    </p>
                    {(selectedSkill.roles.length > 0 ||
                      selectedSkill.recommended_tools.length > 0) && (
                      <div className="flex flex-wrap items-center gap-1.5">
                        {selectedSkill.roles.map((r) => (
                          <span
                            key={r}
                            className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[0.6875rem]"
                          >
                            role:{r}
                          </span>
                        ))}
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
                              className="px-2 py-0.5 rounded-md bg-zinc-800 hover:bg-zinc-700 text-zinc-200 font-mono text-[0.6875rem] transition"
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
                    )}
                  </div>

                  {/* Disabled Status Note */}
                  {!selectedSkill.enabled && (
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

                  {/* Markdown / Raw Instructions */}
                  {showRawSkill ? (
                    <pre className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 text-xs text-zinc-200 whitespace-pre-wrap font-mono overflow-x-auto leading-relaxed">
                      {selectedSkill.instructions}
                    </pre>
                  ) : (
                    <div className="rounded-2xl border border-zinc-800 bg-zinc-900/40 p-4 sm:p-5">
                      <MarkdownContent
                        content={selectedSkill.instructions}
                        compact
                      />
                    </div>
                  )}

                  {/* Mobile Delete Custom Skill */}
                  {selectedSkill.scope === "global" && (
                    <div className="lg:hidden pt-1">
                      {confirmDeleteSkill === selectedSkill.name ? (
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() =>
                              void handleDeleteSkill(selectedSkill.name)
                            }
                            disabled={
                              busyKey === `del-skill-${selectedSkill.name}`
                            }
                            className="flex-1 py-2 rounded-xl text-xs font-medium bg-rose-600 hover:bg-rose-500 text-white"
                          >
                            Confirm Delete
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteSkill(null)}
                            className="px-4 py-2 rounded-xl text-xs font-medium border border-zinc-800 bg-zinc-900 text-zinc-300"
                          >
                            Cancel
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          onClick={() =>
                            setConfirmDeleteSkill(selectedSkill.name)
                          }
                          className="w-full inline-flex items-center justify-center gap-1.5 py-2 rounded-xl text-xs font-medium text-rose-300 border border-rose-500/30 bg-rose-500/10"
                        >
                          <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                          Delete Custom Playbook
                        </button>
                      )}
                    </div>
                  )}
                </div>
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

            {/* TOOL DETAIL */}
            {tab === "tools" &&
              (selectedTool ? (
                <div className="max-w-3xl mx-auto space-y-5">
                  {!selectedTool.mcp_server && (
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5 flex-wrap">
                        <MetaTag mono>{selectedTool.category}</MetaTag>
                        <MetaTag>built-in</MetaTag>
                      </div>
                      <div className="inline-flex items-center gap-2 shrink-0">
                        <span className="text-xs text-zinc-400">
                          {selectedTool.enabled !== false
                            ? "Enabled"
                            : "Disabled"}
                        </span>
                        <PlaybookSwitch
                          checked={selectedTool.enabled !== false}
                          disabled={busyKey === `toggle-tool-${selectedTool.name}`}
                          label={`${selectedTool.enabled !== false ? "Disable" : "Enable"} ${selectedTool.name} tool`}
                          onChange={() =>
                            void handleToggleToolEnabled(
                              selectedTool.name,
                              selectedTool.enabled === false,
                            )
                          }
                        />
                      </div>
                    </div>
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

                  <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 p-4 sm:p-5 space-y-4">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="space-y-1 min-w-0">
                        <div className="flex items-center gap-2 flex-wrap">
                          <h2 className="font-mono text-base font-semibold text-zinc-100 break-all">
                            {selectedTool.name}
                          </h2>
                          <MetaTag mono>{selectedTool.category}</MetaTag>
                        </div>
                      </div>
                      <div className="flex flex-wrap items-center gap-1.5">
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
                        {selectedTool.requires_code_exec && (
                          <MetaTag tone="amber">
                            <Terminal className="h-3 w-3" aria-hidden="true" />
                            exec
                          </MetaTag>
                        )}
                      </div>
                    </div>

                    <p className="text-xs text-zinc-300 leading-relaxed">
                      {selectedTool.description}
                    </p>

                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-3 border-t border-zinc-800/80 text-xs">
                      <div className="rounded-xl border border-zinc-800 bg-zinc-950/70 p-3 space-y-1.5">
                        <div className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                          Allowed Roles
                        </div>
                        <div className="flex flex-wrap gap-1">
                          {selectedTool.allowed_roles.map((role) => (
                            <span
                              key={role}
                              className="px-2 py-0.5 rounded-md bg-violet-500/15 text-violet-300 text-[0.6875rem]"
                            >
                              {role}
                            </span>
                          ))}
                        </div>
                      </div>

                      <div className="rounded-xl border border-zinc-800 bg-zinc-950/70 p-3 space-y-1.5">
                        <div className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                          Source &amp; Governance
                        </div>
                        <div className="font-mono text-xs text-zinc-300">
                          {selectedTool.mcp_server
                            ? `MCP server: ${selectedTool.mcp_server}`
                            : "Built-in Symphony runtime"}
                        </div>
                        {SCOPED_TOOL_NAMES.has(selectedTool.name) && (
                          <p className="text-[0.6875rem] text-zinc-500">
                            Governed by active Trust Profile &amp; Permissions
                            rules.
                          </p>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* Related Playbooks */}
                  {relatedPlaybooksForSelectedTool.length > 0 && (
                    <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                      <div className="px-4 py-3 flex items-center justify-between">
                        <span className="text-xs font-semibold text-zinc-200">
                          Recommended By Playbooks
                        </span>
                        <span className="font-mono text-[0.6875rem] text-zinc-400">
                          {relatedPlaybooksForSelectedTool.length}
                        </span>
                      </div>
                      <div className="p-3.5 flex flex-wrap gap-1.5">
                        {relatedPlaybooksForSelectedTool.map((sk) => (
                          <button
                            key={sk.name}
                            type="button"
                            onClick={() => jumpToPlaybook(sk.name)}
                            className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950/80 hover:border-violet-500/45 hover:text-violet-200 font-mono text-xs text-zinc-300 transition"
                          >
                            <StatusDot
                              tone={sk.enabled ? "emerald" : "neutral"}
                            />
                            {sk.name}
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* Collapsible Parameters Schema */}
                  {selectedTool.parameters_schema &&
                    Object.keys(selectedTool.parameters_schema).length > 0 && (
                      <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
                        <button
                          type="button"
                          onClick={() => setShowToolSchema((prev) => !prev)}
                          aria-expanded={showToolSchema}
                          className="w-full px-4 py-3 flex items-center justify-between text-xs font-semibold text-zinc-200 hover:bg-zinc-800/40 transition"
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
                      </div>
                    )}
                </div>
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

            {/* MCP SERVER DETAIL */}
            {tab === "mcp" &&
              (selectedMcp ? (
                <div className="max-w-3xl mx-auto space-y-5">
                  {selectedMcp.status.last_error && (
                    <div className="rounded-xl border border-rose-500/35 bg-rose-500/10 px-4 py-3 text-xs text-rose-200">
                      {selectedMcp.status.last_error}
                    </div>
                  )}

                  {/* Connection Details Card */}
                  <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3 flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-zinc-200">
                        Connection Details
                      </span>
                      <MetaTag mono>{selectedMcp.config.transport.type}</MetaTag>
                    </div>
                    <div className="p-4 space-y-2">
                      <div className="text-[0.6875rem] font-semibold uppercase tracking-wider text-zinc-500">
                        {selectedMcp.config.transport.type === "stdio"
                          ? "Command & Arguments"
                          : "Endpoint URL"}
                      </div>
                      <div className="rounded-lg border border-zinc-800 bg-zinc-950 px-3 py-2 font-mono text-xs text-zinc-200 break-all">
                        {formatTransportSummary(selectedMcp.config.transport)}
                      </div>
                    </div>
                  </div>

                  {/* Exposed Tools Card */}
                  <div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
                    <div className="px-4 py-3 flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-zinc-200">
                        Exposed Tools
                      </span>
                      <span className="font-mono text-[0.6875rem] text-zinc-400">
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
                              className="px-2.5 py-1 rounded-lg border border-zinc-800 bg-zinc-950 hover:border-violet-500/45 hover:text-violet-200 font-mono text-xs text-zinc-300 transition"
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
                  </div>

                  {/* Mobile Actions */}
                  <div className="lg:hidden flex items-center gap-2 pt-1">
                    <button
                      type="button"
                      onClick={() =>
                        void handleRefreshMcp(selectedMcp.config.name)
                      }
                      disabled={
                        busyKey === `refresh-mcp-${selectedMcp.config.name}`
                      }
                      className="flex-1 inline-flex items-center justify-center gap-1.5 py-2 rounded-xl text-xs font-medium border border-zinc-700 bg-zinc-900 text-zinc-200 hover:bg-zinc-800 transition"
                    >
                      <RefreshCw
                        className={`h-3.5 w-3.5 ${
                          busyKey === `refresh-mcp-${selectedMcp.config.name}`
                            ? "animate-spin"
                            : ""
                        }`}
                        aria-hidden="true"
                      />
                      Reconnect
                    </button>
                    {confirmDeleteMcp === selectedMcp.config.name ? (
                      <InlineConfirm
                        confirmLabel="Confirm"
                        busy={busyKey === `del-mcp-${selectedMcp.config.name}`}
                        onConfirm={() =>
                          void handleDeleteMcp(selectedMcp.config.name)
                        }
                        onCancel={() => setConfirmDeleteMcp(null)}
                      />
                    ) : (
                      <button
                        type="button"
                        onClick={() =>
                          setConfirmDeleteMcp(selectedMcp.config.name)
                        }
                        className="flex-1 inline-flex items-center justify-center gap-1.5 py-2 rounded-xl text-xs font-medium border border-rose-500/30 bg-rose-500/10 text-rose-300"
                      >
                        <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                        Remove
                      </button>
                    )}
                  </div>
                </div>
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
                    onClick={() => setShowAddMcp(true)}
                    className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
                  >
                    <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                    Connect MCP Server
                  </button>
                </div>
              ))}
          </div>
        </div>
      </div>

      {/* NEW SKILL SHEET / DRAWER */}
      {showNewSkill && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="New SKILL.md Playbook"
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
          onClick={() => setShowNewSkill(false)}
        >
          <div
            className="w-full md:max-w-lg max-h-[85dvh] md:max-h-none md:h-full rounded-t-3xl md:rounded-none border-t md:border-t-0 md:border-l border-zinc-800 bg-zinc-900 flex flex-col shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="md:hidden w-10 h-1 rounded-full bg-zinc-700 mx-auto mt-2.5 shrink-0" />
            <div className="px-4 py-3.5 border-b border-zinc-800 flex items-center justify-between gap-2 shrink-0">
              <h3 className="text-sm font-semibold text-zinc-100 flex items-center gap-1.5">
                <Sparkles
                  className="h-4 w-4 text-violet-400"
                  aria-hidden="true"
                />
                New SKILL.md Playbook
              </h3>
              <button
                type="button"
                onClick={() => setShowNewSkill(false)}
                aria-label="Close new playbook sheet"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <div className="p-4 space-y-3.5 overflow-y-auto flex-1">
              <div className="space-y-1">
                <label
                  htmlFor="new-playbook-slug"
                  className="text-xs font-medium text-zinc-400"
                >
                  Playbook slug
                </label>
                <input
                  id="new-playbook-slug"
                  type="text"
                  value={newSkillName}
                  onChange={(e) => {
                    const val = e.target.value;
                    setNewSkillName(val);
                    setNewSkillBody((prev) =>
                      prev.replace(
                        /^name:\s*.*$/m,
                        `name: ${val.trim() || "my-custom-skill"}`,
                      ),
                    );
                  }}
                  placeholder="skill-slug-name"
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
              <div className="space-y-1">
                <label
                  htmlFor="new-playbook-body"
                  className="text-xs font-medium text-zinc-400"
                >
                  SKILL.md contents
                </label>
                <textarea
                  id="new-playbook-body"
                  rows={12}
                  value={newSkillBody}
                  onChange={(e) => setNewSkillBody(e.target.value)}
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 p-3 text-xs text-zinc-100 font-mono leading-relaxed focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>
            </div>

            <div className="px-4 py-3 border-t border-zinc-800 safe-bottom flex items-center justify-end gap-2 shrink-0">
              <button
                type="button"
                onClick={() => setShowNewSkill(false)}
                className="px-3.5 py-2 rounded-lg text-xs font-medium border border-zinc-700 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleSaveCustomSkill()}
                disabled={busyKey === "save-skill"}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
              >
                {busyKey === "save-skill" && (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                )}
                Save Playbook
              </button>
            </div>
          </div>
        </div>
      )}

      {/* ADD MCP SERVER SHEET / DRAWER */}
      {showAddMcp && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="Connect MCP Server"
          className="fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px] flex items-end md:items-stretch md:justify-end"
          onClick={() => setShowAddMcp(false)}
        >
          <div
            className="w-full md:max-w-md max-h-[85dvh] md:max-h-none md:h-full rounded-t-3xl md:rounded-none border-t md:border-t-0 md:border-l border-zinc-800 bg-zinc-900 flex flex-col shadow-2xl"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="md:hidden w-10 h-1 rounded-full bg-zinc-700 mx-auto mt-2.5 shrink-0" />
            <div className="px-4 py-3.5 border-b border-zinc-800 flex items-center justify-between gap-2 shrink-0">
              <h3 className="text-sm font-semibold text-zinc-100 flex items-center gap-1.5">
                <Plug
                  className="h-4 w-4 text-violet-400"
                  aria-hidden="true"
                />
                Connect MCP Server
              </h3>
              <button
                type="button"
                onClick={() => setShowAddMcp(false)}
                aria-label="Close connect MCP sheet"
                className="h-8 w-8 rounded-lg border border-zinc-800 bg-zinc-950/70 text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800 flex items-center justify-center shrink-0 transition"
              >
                <X className="h-4 w-4" aria-hidden="true" />
              </button>
            </div>

            <div className="p-4 space-y-3.5 overflow-y-auto flex-1">
              <div className="space-y-1">
                <label
                  htmlFor="mcp-server-name"
                  className="text-xs font-medium text-zinc-400"
                >
                  Server name
                </label>
                <input
                  id="mcp-server-name"
                  type="text"
                  value={mcpName}
                  onChange={(e) => setMcpName(e.target.value)}
                  placeholder="e.g. github, postgres, filesystem"
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                />
              </div>

              <div className="space-y-1">
                <label
                  htmlFor="mcp-transport"
                  className="text-xs font-medium text-zinc-400"
                >
                  Transport
                </label>
                <select
                  id="mcp-transport"
                  value={mcpType}
                  onChange={(e) =>
                    setMcpType(e.target.value as "stdio" | "http")
                  }
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                >
                  <option value="stdio">Stdio Subprocess</option>
                  <option value="http">Streamable HTTP</option>
                </select>
              </div>

              {mcpType === "stdio" ? (
                <>
                  <div className="space-y-1">
                    <label
                      htmlFor="mcp-command"
                      className="text-xs font-medium text-zinc-400"
                    >
                      Command
                    </label>
                    <input
                      id="mcp-command"
                      type="text"
                      value={mcpCommand}
                      onChange={(e) => setMcpCommand(e.target.value)}
                      placeholder="npx, uvx, python3"
                      className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                  </div>
                  <div className="space-y-1">
                    <label
                      htmlFor="mcp-args"
                      className="text-xs font-medium text-zinc-400"
                    >
                      Arguments (space separated)
                    </label>
                    <input
                      id="mcp-args"
                      type="text"
                      value={mcpArgs}
                      onChange={(e) => setMcpArgs(e.target.value)}
                      placeholder="-y @modelcontextprotocol/server-filesystem ."
                      className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                    />
                  </div>
                </>
              ) : (
                <div className="space-y-1">
                  <label
                    htmlFor="mcp-endpoint-url"
                    className="text-xs font-medium text-zinc-400"
                  >
                    Endpoint URL
                  </label>
                  <input
                    id="mcp-endpoint-url"
                    type="text"
                    value={mcpUrl}
                    onChange={(e) => setMcpUrl(e.target.value)}
                    placeholder="https://example.com/mcp"
                    className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 font-mono placeholder:text-zinc-500 focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30"
                  />
                </div>
              )}
            </div>

            <div className="px-4 py-3 border-t border-zinc-800 safe-bottom flex items-center justify-end gap-2 shrink-0">
              <button
                type="button"
                onClick={() => setShowAddMcp(false)}
                className="px-3.5 py-2 rounded-lg text-xs font-medium border border-zinc-700 bg-zinc-900 text-zinc-300 hover:bg-zinc-800 transition"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void handleAddMcpServer()}
                disabled={busyKey === "add-mcp"}
                className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition"
              >
                {busyKey === "add-mcp" ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : (
                  <Plus className="h-3.5 w-3.5" aria-hidden="true" />
                )}
                Connect Server
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
