import type {
  AgentMessage,
  ChatToolEventPayload,
  LiveStreamBlock,
  LiveToolCallItem,
  MeshLiveChatEvent,
  SessionContextSnapshot,
  SubagentRun,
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

  return blocks;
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
      ev.kind === "background_job_completed"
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
    }
  | {
      kind: "subagent";
      tsMs: number;
      createdAt: string;
      id: string;
      subagent: SubagentRun;
    };

export function extractSubagentIdFromToolOutput(
  outputPreview?: string | null,
): string | null {
  if (!outputPreview) return null;
  try {
    const parsed = JSON.parse(outputPreview);
    if (
      parsed &&
      typeof parsed === "object" &&
      typeof parsed.subagent_id === "string" &&
      parsed.subagent_id.trim()
    ) {
      return parsed.subagent_id.trim();
    }
  } catch {
    // Not JSON or truncated — fall back to regex match for `"subagent_id": "sa-..."`
    const m = outputPreview.match(/"subagent_id"\s*:\s*"([^"]+)"/);
    if (m && m[1]?.trim()) return m[1].trim();
  }
  return null;
}

function extractSubagentRoleFromArgs(argsJson?: string | null): string | null {
  if (!argsJson) return null;
  try {
    const parsed = JSON.parse(argsJson);
    if (
      parsed &&
      typeof parsed === "object" &&
      typeof parsed.role === "string" &&
      parsed.role.trim()
    ) {
      return parsed.role.trim();
    }
  } catch {
    return null;
  }
  return null;
}

export function subagentRunToToolCallItem(sa: SubagentRun): LiveToolCallItem {
  return {
    id: `subagent-run-${sa.id}`,
    tool_name: "subagent",
    arguments_json: JSON.stringify({
      role: sa.role,
      task: sa.task,
      mode: sa.mode,
    }),
    output_preview: sa.summary_output ?? "",
    status:
      sa.status === "running" || sa.status === "paused_approval"
        ? "running"
        : sa.status === "succeeded"
          ? "succeeded"
          : "failed",
    duration_ms: sa.duration_ms,
    modified_files: sa.modified_files,
    subagent: sa,
  };
}

export interface BuildOrchestrateTimelineOptions {
  /** Subagent IDs currently attached to the live streaming turn so they are not duplicated. */
  excludeSubagentIds?: ReadonlySet<string>;
  /** True while a live streaming turn is active; avoids inserting active orphan runs into persisted turns. */
  isGenerating?: boolean;
}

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
 * Interleaves persisted messages, tool invocations, and subagent runs strictly chronologically.
 *
 * Architectural invariant: every tool call and subagent MUST appear at the exact point in the
 * turn where it was invoked — never pinned after prose or at the bottom of a turn/chat.
 * Consecutive tool calls (including nested subagent calls) are grouped into a single `tools`
 * block; any assistant text emitted between tool batches splits them into separate interleaved
 * blocks within the same assistant turn.
 */
export function buildOrchestrateTimeline(
  messages: AgentMessage[],
  toolInvocations: ToolInvocationRecord[],
  subagents: SubagentRun[] = [],
  options?: BuildOrchestrateTimelineOptions,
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

  // Link each `subagent` tool invocation to its matching `SubagentRun` by `subagent_id`
  // (falling back to role + closest timestamp if the receipt was truncated/legacy).
  const subagentById = new Map<string, SubagentRun>();
  for (const sa of subagents) {
    subagentById.set(sa.id, sa);
  }
  const matchedSubagentIds = new Set<string>();
  const toolSubagentMap = new Map<string, SubagentRun>();

  for (const record of toolInvocations) {
    if (record.tool_name !== "subagent") continue;
    const sid = extractSubagentIdFromToolOutput(record.output_preview);
    if (sid && subagentById.has(sid) && !matchedSubagentIds.has(sid)) {
      const sa = subagentById.get(sid)!;
      toolSubagentMap.set(record.id, sa);
      matchedSubagentIds.add(sid);
    }
  }

  // Secondary fallback for any `subagent` tool record without an exact `subagent_id` match.
  for (const record of toolInvocations) {
    if (record.tool_name !== "subagent" || toolSubagentMap.has(record.id)) {
      continue;
    }
    const role = extractSubagentRoleFromArgs(record.arguments_json);
    const recTs = Date.parse(record.created_at) || 0;
    let best: SubagentRun | null = null;
    let bestDiff = 15_000;
    for (const sa of subagents) {
      if (matchedSubagentIds.has(sa.id)) continue;
      if (role && sa.role !== role) continue;
      const saTs = Date.parse(sa.created_at) || 0;
      const diff = Math.abs(saTs - recTs);
      if (diff <= bestDiff) {
        best = sa;
        bestDiff = diff;
      }
    }
    if (best) {
      toolSubagentMap.set(record.id, best);
      matchedSubagentIds.add(best.id);
    }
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

  // Any remaining unmatched subagent run (e.g. legacy DB row without a tool invocation record)
  // is still inserted chronologically by `created_at` so it never floats to the bottom.
  for (const sa of subagents) {
    if (matchedSubagentIds.has(sa.id)) continue;
    if (options?.excludeSubagentIds?.has(sa.id)) continue;
    if (
      options?.isGenerating &&
      (sa.status === "running" || sa.status === "paused_approval")
    ) {
      continue;
    }
    events.push({
      kind: "subagent",
      tsMs: Date.parse(sa.created_at) || 0,
      createdAt: sa.created_at,
      id: sa.id,
      subagent: sa,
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
    } else if (
      evt.kind === "tool" &&
      evt.record.tool_name === SESSION_CONTEXT_TOOL_NAME
    ) {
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
      const item: LiveToolCallItem =
        evt.kind === "subagent"
          ? subagentRunToToolCallItem(evt.subagent)
          : (() => {
              const base = toLiveToolCallItem(evt.record);
              const linked = toolSubagentMap.get(evt.record.id);
              return linked ? { ...base, subagent: linked } : base;
            })();
      const eventId = evt.kind === "subagent" ? `sa-${evt.subagent.id}` : evt.record.id;
      const createdAt = evt.createdAt;
      const last = timeline[timeline.length - 1];
      if (last && last.kind === "assistant_turn") {
        const lastBlock = last.blocks[last.blocks.length - 1];
        if (lastBlock && lastBlock.kind === "tools") {
          lastBlock.items.push(item);
        } else {
          last.blocks.push({
            kind: "tools",
            id: `tools-${eventId}`,
            items: [item],
          });
        }
      } else {
        timeline.push({
          kind: "assistant_turn",
          id: `turn-tools-${eventId}`,
          sender_role: "conductor",
          sender_node_id: null,
          created_at: createdAt,
          hasMessageHeader: false,
          blocks: [
            {
              kind: "tools",
              id: `tools-${eventId}`,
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
 * Collects the IDs of `SubagentRun`s that are linked to `subagent` tool calls inside
 * `liveBlocks` so persisted turns don't duplicate them while the turn is streaming.
 */
export function collectLiveSubagentIds(
  blocks: LiveStreamBlock[],
  subagents: SubagentRun[],
): Set<string> {
  const matched = new Set<string>();
  if (subagents.length === 0) return matched;
  const byId = new Map(subagents.map((sa) => [sa.id, sa]));

  for (const block of blocks) {
    if (block.kind !== "tools") continue;
    for (const item of block.items) {
      if (item.tool_name !== "subagent") continue;
      const sid = extractSubagentIdFromToolOutput(item.output_preview);
      if (sid && byId.has(sid)) {
        matched.add(sid);
      }
    }
  }
  return matched;
}

/**
 * Condenses consecutive thought segments and tool invocations inside a live
 * streaming turn into unified chronological `activity` blocks while keeping
 * visible markdown prose inline and linking any `subagent` tool calls to their
 * live `SubagentRun` records.
 */
export function condenseLiveStreamBlocks(
  blocks: LiveStreamBlock[],
  subagents: SubagentRun[] = [],
  unmatchedActiveSubagents: SubagentRun[] = [],
): CondensedTurnBlock[] {
  const byId = new Map(subagents.map((sa) => [sa.id, sa]));
  const matchedIds = new Set<string>();
  const itemToSubagent = new Map<string, SubagentRun>();

  // Pass 1: exact match by `subagent_id` in the tool receipt.
  for (const block of blocks) {
    if (block.kind !== "tools") continue;
    for (const item of block.items) {
      if (item.tool_name !== "subagent") continue;
      const sid = extractSubagentIdFromToolOutput(item.output_preview);
      if (sid && byId.has(sid) && !matchedIds.has(sid)) {
        itemToSubagent.set(item.id, byId.get(sid)!);
        matchedIds.add(sid);
      }
    }
  }

  // Pass 2: match in-flight `subagent` tool calls (before receipt arrives) by role.
  for (const block of blocks) {
    if (block.kind !== "tools") continue;
    for (const item of block.items) {
      if (item.tool_name !== "subagent" || itemToSubagent.has(item.id)) {
        continue;
      }
      const role = extractSubagentRoleFromArgs(item.arguments_json);
      const candidate = subagents.find(
        (sa) =>
          !matchedIds.has(sa.id) &&
          (sa.status === "running" || sa.status === "paused_approval") &&
          (!role || sa.role === role),
      );
      if (candidate) {
        itemToSubagent.set(item.id, candidate);
        matchedIds.add(candidate.id);
      }
    }
  }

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
        const linked = itemToSubagent.get(item.id);
        pushActivityStep(out, {
          kind: "tool",
          id: item.id,
          item: linked ? { ...item, subagent: linked } : item,
        });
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

  // Fallback for active subagents whose live tool_start event wasn't captured (e.g. mid-turn reconnect):
  // insert them BEFORE any trailing prose so execution artifacts never appear below final prose.
  const orphanActives = unmatchedActiveSubagents.filter(
    (sa) => !matchedIds.has(sa.id),
  );
  if (orphanActives.length > 0) {
    const syntheticSteps: ActivityStepItem[] = orphanActives.map((sa) => ({
      kind: "tool",
      id: `subagent-run-${sa.id}`,
      item: subagentRunToToolCallItem(sa),
    }));
    const lastBlock = out[out.length - 1];
    if (lastBlock && lastBlock.kind === "activity") {
      lastBlock.items.push(...syntheticSteps);
    } else if (lastBlock && lastBlock.kind === "prose") {
      // Insert strictly before trailing prose
      const prevBlock = out[out.length - 2];
      if (prevBlock && prevBlock.kind === "activity") {
        prevBlock.items.push(...syntheticSteps);
      } else {
        out.splice(out.length - 1, 0, {
          kind: "activity",
          id: `activity-subagents-${orphanActives[0].id}`,
          items: syntheticSteps,
        });
      }
    } else {
      out.push({
        kind: "activity",
        id: `activity-subagents-${orphanActives[0].id}`,
        items: syntheticSteps,
      });
    }
  }

  return out;
}
