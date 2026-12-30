import type {
  AgentMessage,
  ChatToolEventPayload,
  LiveStreamBlock,
  LiveSubagentState,
  LiveToolCallItem,
  MeshLiveChatEvent,
  SessionContextSnapshot,
  SubagentProgressUpdate,
  ToolInvocationRecord,
} from "./types";
import { toLiveToolCallItem } from "./components/ToolCallsPanel";
import { splitThinkingSegments } from "./components/MarkdownContent";

export const SESSION_CONTEXT_TOOL_NAME = "__session_context";

export type ActivityStepItem =
  | {
      kind: "session_context";
      id: string;
      snapshot: SessionContextSnapshot;
    }
  | {
      kind: "thought";
      id: string;
      text: string;
      isStreaming: boolean;
    }
  | {
      kind: "tool";
      id: string;
      item: LiveToolCallItem;
    };

export type CondensedTurnBlock =
  | { kind: "session_context"; id: string; snapshot: SessionContextSnapshot }
  | { kind: "activity"; id: string; items: ActivityStepItem[] }
  | { kind: "prose"; id: string; content: string };

export type AssistantTimelineBlock =
  | { kind: "session_context"; id: string; snapshot: SessionContextSnapshot }
  | { kind: "tools"; id: string; items: LiveToolCallItem[] }
  | { kind: "text"; id: string; message: AgentMessage };

export function parseSessionContextSnapshot(
  argsJson: string,
): SessionContextSnapshot | null {
  if (!argsJson) return null;
  try {
    const parsed = JSON.parse(argsJson) as Partial<SessionContextSnapshot>;
    if (!parsed || typeof parsed !== "object") return null;
    if (typeof parsed.mode !== "string") return null;
    const tools = Array.isArray(parsed.tools)
      ? parsed.tools.filter(
          (t): t is SessionContextSnapshot["tools"][number] =>
            Boolean(t) &&
            typeof t === "object" &&
            typeof t.name === "string" &&
            typeof t.category === "string" &&
            typeof t.read_only === "boolean",
        )
      : [];
    const skills = Array.isArray(parsed.skills)
      ? parsed.skills
          .filter(
            (s): s is SessionContextSnapshot["skills"][number] =>
              Boolean(s) &&
              typeof s === "object" &&
              typeof s.name === "string" &&
              typeof s.scope === "string",
          )
          .map((s) => ({
            name: s.name,
            scope: s.scope,
            auto_loaded: Boolean(s.auto_loaded),
          }))
      : [];
    return { mode: parsed.mode, tools, skills };
  } catch {
    return null;
  }
}

export type OrchestrateTimelineItem =
  | { kind: "user"; id: string; message: AgentMessage }
  | {
      kind: "assistant_turn";
      id: string;
      sender_role: "conductor" | "worker" | "system";
      sender_node_id: string | null;
      created_at: string;
      hasMessageHeader: boolean;
      blocks: AssistantTimelineBlock[];
    };

function appendToolItemToLiveBlocks(
  blocks: LiveStreamBlock[],
  item: LiveToolCallItem,
): LiveStreamBlock[] {
  const last = blocks[blocks.length - 1];
  if (last && last.kind === "tools") {
    return [
      ...blocks.slice(0, -1),
      { ...last, items: [...last.items, item] },
    ];
  }
  return [
    ...blocks,
    {
      kind: "tools",
      id: `live-tools-${blocks.length}-${item.id}`,
      items: [item],
    },
  ];
}

function updateToolItemInLiveBlocks(
  blocks: LiveStreamBlock[],
  predicate: (item: LiveToolCallItem) => boolean,
  updater: (item: LiveToolCallItem) => LiveToolCallItem,
): LiveStreamBlock[] | null {
  for (let bIdx = blocks.length - 1; bIdx >= 0; bIdx--) {
    const block = blocks[bIdx];
    if (block.kind !== "tools") continue;
    for (let iIdx = block.items.length - 1; iIdx >= 0; iIdx--) {
      if (predicate(block.items[iIdx])) {
        const nextItems = [...block.items];
        nextItems[iIdx] = updater(nextItems[iIdx]);
        const nextBlocks = [...blocks];
        nextBlocks[bIdx] = { ...block, items: nextItems };
        return nextBlocks;
      }
    }
  }
  return null;
}

function hasLiveToolId(blocks: LiveStreamBlock[], id: string): boolean {
  for (const block of blocks) {
    if (block.kind === "tools" && block.items.some((item) => item.id === id)) {
      return true;
    }
  }
  return false;
}

function countLiveToolItems(blocks: LiveStreamBlock[]): number {
  let count = 0;
  for (const block of blocks) {
    if (block.kind === "tools") count += block.items.length;
  }
  return count;
}

/**
 * Appends a streamed text delta to the interleaved live blocks list.
 * Consecutive text deltas merge into the current text block; when text arrives
 * after a tool batch, a new text block is started (ignoring leading whitespace-only
 * chunks so blank bubbles don't appear between tool batches).
 */
export function appendLiveTextDelta(
  blocks: LiveStreamBlock[],
  delta: string,
): LiveStreamBlock[] {
  if (!delta) return blocks;
  const last = blocks[blocks.length - 1];
  if (last && last.kind === "text") {
    return [
      ...blocks.slice(0, -1),
      { ...last, content: last.content + delta },
    ];
  }
  if (delta.trim().length === 0) {
    return blocks;
  }
  const cleaned = delta.replace(/^\n+/, "");
  return [
    ...blocks,
    {
      kind: "text",
      id: `live-text-${blocks.length}`,
      content: cleaned,
    },
  ];
}

/**
 * Applies a live tool/skill event to the interleaved live blocks list.
 * Consecutive tool calls are grouped into a single tools block, while a tool call
 * arriving after streamed text starts a new tools block below that text.
 * Completion events update their matching tool call in-place in its original group.
 */
function liveToolKey(turn: number, callId: string): string {
  return `turn:${turn}:${callId}`;
}

export function applyLiveToolEvent(
  blocks: LiveStreamBlock[],
  payload: ChatToolEventPayload,
): LiveStreamBlock[] {
  if (payload.kind === "session_context_loaded") {
    return [
      ...blocks,
      {
        kind: "session_context",
        id: `live-session-context-${blocks.length}`,
        snapshot: payload.snapshot,
      },
    ];
  }

  if (payload.kind === "skill_loaded") {
    const alreadyInSessionContext = blocks.some(
      (b) =>
        b.kind === "session_context" &&
        b.snapshot.skills.some(
          (s) => s.auto_loaded && s.name === payload.skill_name,
        ),
    );
    if (alreadyInSessionContext) {
      return blocks;
    }
    const seq = countLiveToolItems(blocks);
    return appendToolItemToLiveBlocks(blocks, {
      id: `skill-${payload.skill_name}-${seq}`,
      tool_name: payload.skill_name,
      arguments_json: JSON.stringify({ scope: payload.scope }),
      output_preview: `Loaded skill (${payload.scope})`,
      status: "succeeded",
      duration_ms: 0,
      is_skill: true,
    });
  }

  if (payload.kind === "tool_start") {
    const id = liveToolKey(payload.turn, payload.call_id);
    if (hasLiveToolId(blocks, id)) return blocks;
    const argsJson = JSON.stringify(payload.arguments ?? {});
    return appendToolItemToLiveBlocks(blocks, {
      id,
      tool_name: payload.tool_name,
      arguments_json: argsJson,
      output_preview: "",
      status: "running",
      duration_ms: null,
    });
  }

  if (payload.kind === "tool_end") {
    const id = liveToolKey(payload.turn, payload.call_id);
    const updated = updateToolItemInLiveBlocks(
      blocks,
      (item) => item.id === id,
      (item) => ({
        ...item,
        output_preview: payload.output_preview,
        status: payload.success ? "succeeded" : "failed",
        duration_ms: payload.duration_ms,
        modified_files: payload.modified_files,
      }),
    );
    if (updated) return updated;

    return appendToolItemToLiveBlocks(blocks, {
      id,
      tool_name: payload.tool_name,
      arguments_json: "{}",
      output_preview: payload.output_preview,
      status: payload.success ? "succeeded" : "failed",
      duration_ms: payload.duration_ms,
      modified_files: payload.modified_files,
    });
  }

  if (payload.kind === "tool_backgrounded") {
    const id = liveToolKey(payload.turn, payload.call_id);
    const updated = updateToolItemInLiveBlocks(
      blocks,
      (item) => item.id === id,
      (item) => ({
        ...item,
        job_id: payload.job_id,
        output_preview:
          item.output_preview || `Running in background (${payload.job_id})…`,
      }),
    );
    return updated ?? blocks;
  }

  if (payload.kind === "background_job_completed") {
    const updated = updateToolItemInLiveBlocks(
      blocks,
      (item) => item.job_id === payload.job_id,
      (item) => ({
        ...item,
        output_preview: payload.output_preview,
        status: payload.success ? "succeeded" : "failed",
        duration_ms: payload.duration_ms,
        modified_files: payload.modified_files,
      }),
    );
    if (updated) return updated;

    return appendToolItemToLiveBlocks(blocks, {
      id: `bg-${payload.job_id}`,
      job_id: payload.job_id,
      tool_name: payload.tool_name,
      arguments_json: "{}",
      output_preview: payload.output_preview,
      status: payload.success ? "succeeded" : "failed",
      duration_ms: payload.duration_ms,
      modified_files: payload.modified_files,
    });
  }

  if (payload.kind === "subagent_progress") {
    const u = payload.update;
    const suffix = u.call_id ? `:${u.call_id}` : "";
    const matcher = u.call_id
      ? (item: LiveToolCallItem) =>
          item.id === u.call_id || item.id.endsWith(suffix)
      : (item: LiveToolCallItem) =>
          item.tool_name === "delegate_subtasks" && item.status === "running";
    const updated = updateToolItemInLiveBlocks(blocks, matcher, (item) => ({
      ...item,
      subagents: mergeSubagentProgress(item.subagents ?? [], u),
    }));
    return updated ?? blocks;
  }

  return blocks;
}

function mergeSubagentProgress(
  existing: LiveSubagentState[],
  u: SubagentProgressUpdate,
): LiveSubagentState[] {
  const next = [...existing];
  const idx = next.findIndex((s) => s.index === u.subagent_index);
  const prev: LiveSubagentState =
    idx >= 0
      ? next[idx]
      : {
          index: u.subagent_index,
          title: u.title,
          allow_writes: Boolean(u.allow_writes),
          status: "queued",
          worker_display_name: null,
          model_id: null,
          tok_per_sec: null,
          duration_ms: null,
          current_tool: null,
          handoff_note: null,
          tools: [],
          output_preview: "",
        };

  const normalizedStatus: LiveSubagentState["status"] =
    u.status === "completed"
      ? "completed"
      : u.status === "failed"
        ? "failed"
        : u.status === "yielded"
          ? "yielded"
          : u.status === "running" || u.status === "tool_call"
            ? "running"
            : prev.status;

  const tools = [...prev.tools];
  let currentTool = prev.current_tool;
  if (u.status === "tool_call" && u.tool_name) {
    const detail = u.tool_detail?.trim() ?? "";
    currentTool = detail ? `${u.tool_name} ${detail}` : u.tool_name;
    tools.push({ tool_name: u.tool_name, detail });
  } else if (u.status === "completed" || u.status === "failed") {
    currentTool = null;
  }

  const merged: LiveSubagentState = {
    index: u.subagent_index,
    title: u.title || prev.title,
    allow_writes: u.allow_writes ?? prev.allow_writes,
    status: normalizedStatus,
    worker_display_name: u.worker_display_name ?? prev.worker_display_name,
    model_id: u.model_id ?? prev.model_id,
    tok_per_sec: u.tok_per_sec ?? prev.tok_per_sec,
    duration_ms: u.duration_ms ?? prev.duration_ms,
    current_tool: currentTool,
    handoff_note: u.handoff_note ?? prev.handoff_note,
    tools,
    output_preview: u.output_preview ?? prev.output_preview,
  };

  if (idx >= 0) {
    next[idx] = merged;
  } else {
    next.push(merged);
    next.sort((a, b) => a.index - b.index);
  }
  return next;
}

/**
 * Replays a snapshot of mesh-synced live chat events into interleaved `LiveStreamBlock[]`
 * using the exact same reducer as live incremental events.
 */
export function replayLiveStreamEvents(
  events: MeshLiveChatEvent[],
): LiveStreamBlock[] {
  let blocks: LiveStreamBlock[] = [];
  for (const ev of events) {
    if (ev.kind === "delta") {
      blocks = appendLiveTextDelta(blocks, ev.delta);
    } else if (
      ev.kind === "session_context_loaded" ||
      ev.kind === "skill_loaded" ||
      ev.kind === "tool_start" ||
      ev.kind === "tool_end" ||
      ev.kind === "tool_backgrounded" ||
      ev.kind === "background_job_completed" ||
      ev.kind === "subagent_progress"
    ) {
      blocks = applyLiveToolEvent(blocks, ev);
    }
  }
  return blocks;
}

type RawChronologicalEvent =
  | {
      kind: "message";
      tsMs: number;
      createdAt: string;
      id: string;
      message: AgentMessage;
    }
  | {
      kind: "tool";
      tsMs: number;
      createdAt: string;
      id: string;
      record: ToolInvocationRecord;
    };

function compareChronological(
  a: RawChronologicalEvent,
  b: RawChronologicalEvent,
): number {
  if (a.tsMs !== b.tsMs) return a.tsMs - b.tsMs;
  if (a.createdAt !== b.createdAt) {
    return a.createdAt < b.createdAt ? -1 : 1;
  }
  if (a.id !== b.id) {
    return a.id < b.id ? -1 : 1;
  }
  return 0;
}

/**
 * Interleaves persisted messages and tool invocations chronologically.
 * Consecutive tool calls are grouped into a single `tools` block; any assistant
 * text emitted between tool batches splits them into separate interleaved blocks
 * within the same assistant turn.
 */
export function buildOrchestrateTimeline(
  messages: AgentMessage[],
  toolInvocations: ToolInvocationRecord[],
): OrchestrateTimelineItem[] {
  const events: RawChronologicalEvent[] = [];

  for (const message of messages) {
    events.push({
      kind: "message",
      tsMs: Date.parse(message.created_at) || 0,
      createdAt: message.created_at,
      id: message.id,
      message,
    });
  }

  for (const record of toolInvocations) {
    events.push({
      kind: "tool",
      tsMs: Date.parse(record.created_at) || 0,
      createdAt: record.created_at,
      id: record.id,
      record,
    });
  }

  events.sort(compareChronological);

  const timeline: OrchestrateTimelineItem[] = [];

  for (const evt of events) {
    if (evt.kind === "message") {
      const m = evt.message;
      if (m.sender_role === "user") {
        timeline.push({ kind: "user", id: m.id, message: m });
        continue;
      }

      const last = timeline[timeline.length - 1];
      const textBlock: AssistantTimelineBlock = {
        kind: "text",
        id: m.id,
        message: m,
      };

      if (last && last.kind === "assistant_turn") {
        const canAdoptToolsOnlyTurn = !last.hasMessageHeader;
        const sameSender =
          last.sender_role === m.sender_role &&
          last.sender_node_id === m.sender_node_id;

        if (canAdoptToolsOnlyTurn || sameSender) {
          if (canAdoptToolsOnlyTurn) {
            last.sender_role = m.sender_role;
            last.sender_node_id = m.sender_node_id;
            last.created_at = m.created_at;
            last.hasMessageHeader = true;
          }
          last.blocks.push(textBlock);
          continue;
        }
      }

      timeline.push({
        kind: "assistant_turn",
        id: m.id,
        sender_role: m.sender_role,
        sender_node_id: m.sender_node_id,
        created_at: m.created_at,
        hasMessageHeader: true,
        blocks: [textBlock],
      });
    } else if (evt.record.tool_name === SESSION_CONTEXT_TOOL_NAME) {
      const snapshot = parseSessionContextSnapshot(evt.record.arguments_json);
      if (!snapshot) continue;
      const ctxBlock: AssistantTimelineBlock = {
        kind: "session_context",
        id: `session-context-${evt.record.id}`,
        snapshot,
      };
      const last = timeline[timeline.length - 1];
      if (last && last.kind === "assistant_turn") {
        last.blocks.push(ctxBlock);
      } else {
        timeline.push({
          kind: "assistant_turn",
          id: `turn-tools-${evt.record.id}`,
          sender_role: "conductor",
          sender_node_id: null,
          created_at: evt.record.created_at,
          hasMessageHeader: false,
          blocks: [ctxBlock],
        });
      }
    } else {
      const item = toLiveToolCallItem(evt.record);
      const last = timeline[timeline.length - 1];
      if (last && last.kind === "assistant_turn") {
        const lastBlock = last.blocks[last.blocks.length - 1];
        if (lastBlock && lastBlock.kind === "tools") {
          lastBlock.items.push(item);
        } else {
          last.blocks.push({
            kind: "tools",
            id: `tools-${evt.record.id}`,
            items: [item],
          });
        }
      } else {
        timeline.push({
          kind: "assistant_turn",
          id: `turn-tools-${evt.record.id}`,
          sender_role: "conductor",
          sender_node_id: null,
          created_at: evt.record.created_at,
          hasMessageHeader: false,
          blocks: [
            {
              kind: "tools",
              id: `tools-${evt.record.id}`,
              items: [item],
            },
          ],
        });
      }
    }
  }

  return timeline;
}

function pushActivityStep(
  out: CondensedTurnBlock[],
  step: ActivityStepItem,
): void {
  const last = out[out.length - 1];
  if (last && last.kind === "activity") {
    last.items.push(step);
  } else {
    out.push({
      kind: "activity",
      id: `activity-${step.id}`,
      items: [step],
    });
  }
}

function appendCondensedTextBlock(
  out: CondensedTurnBlock[],
  blockId: string,
  content: string,
  isLiveTrailingBlock: boolean,
): void {
  const segments = splitThinkingSegments(content);
  for (let i = 0; i < segments.length; i += 1) {
    const seg = segments[i];
    if (seg.kind === "thinking") {
      pushActivityStep(out, {
        kind: "thought",
        id: `${blockId}-thought-${i}`,
        text: seg.text,
        isStreaming: isLiveTrailingBlock && seg.isStreaming,
      });
    } else if (seg.text.trim().length > 0) {
      out.push({
        kind: "prose",
        id: `${blockId}-prose-${i}`,
        content: seg.text,
      });
    }
  }
}

/**
 * Condenses consecutive thought segments and tool invocations inside a persisted
 * assistant turn into unified chronological `activity` blocks while keeping visible
 * markdown prose inline.
 */
export function condenseTimelineBlocks(
  blocks: AssistantTimelineBlock[],
): CondensedTurnBlock[] {
  const out: CondensedTurnBlock[] = [];
  for (const block of blocks) {
    if (block.kind === "session_context") {
      out.push({
        kind: "session_context",
        id: block.id,
        snapshot: block.snapshot,
      });
    } else if (block.kind === "tools") {
      for (const item of block.items) {
        pushActivityStep(out, { kind: "tool", id: item.id, item });
      }
    } else {
      appendCondensedTextBlock(out, block.id, block.message.content, false);
    }
  }
  return out;
}

/**
 * Condenses consecutive thought segments and tool invocations inside a live
 * streaming turn into unified chronological `activity` blocks while keeping
 * visible markdown prose inline.
 */
export function condenseLiveStreamBlocks(
  blocks: LiveStreamBlock[],
): CondensedTurnBlock[] {
  const out: CondensedTurnBlock[] = [];
  for (let idx = 0; idx < blocks.length; idx += 1) {
    const block = blocks[idx];
    if (block.kind === "session_context") {
      out.push({
        kind: "session_context",
        id: block.id,
        snapshot: block.snapshot,
      });
    } else if (block.kind === "tools") {
      for (const item of block.items) {
        pushActivityStep(out, { kind: "tool", id: item.id, item });
      }
    } else {
      const isLiveTrailingBlock = idx === blocks.length - 1;
      appendCondensedTextBlock(
        out,
        block.id,
        block.content,
        isLiveTrailingBlock,
      );
    }
  }
  return out;
}
