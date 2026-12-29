import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ActiveChatStreamSnapshot,
  AgentMessage,
  ChatAgentMode,
  ChatAttachmentInput,
  ChatDeltaEventPayload,
  ChatSession,
  ChatStateEventPayload,
  ChatTitleUpdatedEventPayload,
  ChatToolEventPayload,
  ChatTurnResponse,
  ThinkingLevel,
} from "../types";
import {
  CHAT_DELTA_EVENT,
  CHAT_STATE_EVENT,
  CHAT_TITLE_UPDATED_EVENT,
  CHAT_TOOL_EVENT,
  isTauriRuntime,
} from "./core";

export async function listChatSessions(): Promise<ChatSession[]> {
  if (!isTauriRuntime()) return [];
  return invoke<ChatSession[]>("list_chat_sessions");
}

export async function createChatSession(
  title?: string,
  workspaceId?: string | null,
): Promise<ChatSession> {
  if (!isTauriRuntime()) {
    const now = new Date().toISOString();
    return {
      id: crypto.randomUUID(),
      workspace_id: workspaceId ?? null,
      title: title || "New Chat",
      prompt: title || "New Chat",
      status: "idle",
      created_at: now,
      updated_at: now,
    };
  }
  return invoke<ChatSession>("create_chat_session", {
    title: title ?? null,
    workspaceId: workspaceId ?? null,
  });
}

export async function deleteChatSession(goalId: string): Promise<boolean> {
  if (!isTauriRuntime()) return true;
  return invoke<boolean>("delete_chat_session", { goalId });
}

export async function markChatRead(goalId: string): Promise<string | null> {
  if (!isTauriRuntime()) return new Date().toISOString();
  return invoke<string | null>("mark_chat_read", { goalId });
}

export async function markAllChatsRead(): Promise<number> {
  if (!isTauriRuntime()) return 0;
  return invoke<number>("mark_all_chats_read");
}

export async function listChatMessages(
  goalId: string,
): Promise<AgentMessage[]> {
  if (!isTauriRuntime()) return [];
  return invoke<AgentMessage[]>("list_chat_messages", { goalId });
}

export async function listActiveChatStreams(): Promise<ActiveChatStreamSnapshot[]> {
  if (!isTauriRuntime()) return [];
  return invoke<ActiveChatStreamSnapshot[]>("list_active_chat_streams");
}

export async function sendChatMessage(
  goalId: string,
  content: string,
  modelId?: string | null,
  targetNodeId?: string | null,
  agentMode?: ChatAgentMode | null,
  thinkingLevel?: ThinkingLevel | null,
  attachments?: ChatAttachmentInput[] | null,
): Promise<ChatTurnResponse> {
  return invoke<ChatTurnResponse>("send_chat_message", {
    goalId,
    content,
    attachments: attachments && attachments.length > 0 ? attachments : null,
    modelId: modelId || null,
    targetNodeId:
      targetNodeId && targetNodeId !== "auto" ? targetNodeId : null,
    agentMode: agentMode || null,
    thinkingLevel: thinkingLevel || null,
  });
}

export async function getAttachmentBlob(
  sha256: string,
): Promise<string | null> {
  if (!isTauriRuntime()) return null;
  return invoke<string | null>("get_attachment_blob", { sha256 });
}

export async function abortChatGeneration(
  goalId?: string | null,
): Promise<boolean> {
  if (!isTauriRuntime()) return false;
  return invoke<boolean>("abort_chat_generation", { goalId: goalId ?? null });
}


export async function subscribeChatDeltas(
  handler: (payload: ChatDeltaEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatDeltaEventPayload>(CHAT_DELTA_EVENT, (evt) => {
    handler(evt.payload);
  });
}

export async function subscribeChatTitleUpdates(
  handler: (payload: ChatTitleUpdatedEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatTitleUpdatedEventPayload>(
    CHAT_TITLE_UPDATED_EVENT,
    (evt) => {
      handler(evt.payload);
    },
  );
}

export async function subscribeChatToolEvents(
  handler: (payload: ChatToolEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatToolEventPayload>(CHAT_TOOL_EVENT, (evt) => {
    handler(evt.payload);
  });
}

export async function subscribeChatStateEvents(
  handler: (payload: ChatStateEventPayload) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<ChatStateEventPayload>(CHAT_STATE_EVENT, (evt) => {
    handler(evt.payload);
  });
}

