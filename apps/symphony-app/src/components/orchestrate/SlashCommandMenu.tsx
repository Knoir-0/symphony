import { Brain, CornerDownLeft, Eraser, Plus, Trash2 } from "lucide-react";

export interface SlashCommandOption {
  id: string;
  command: string;
  insertText: string;
  description: string;
  executeImmediately: boolean;
  category: "memory";
}

export const SLASH_COMMANDS: SlashCommandOption[] = [
  {
    id: "memory-open",
    command: "/memory",
    insertText: "/memory",
    description: "Open Memory Manager (this chat & workspace)",
    executeImmediately: true,
    category: "memory",
  },
  {
    id: "memory-clear-conv",
    command: "/memory clear conversation",
    insertText: "/memory clear conversation",
    description: "Clear working memory for this chat",
    executeImmediately: true,
    category: "memory",
  },
  {
    id: "memory-clear-ws",
    command: "/memory clear workspace",
    insertText: "/memory clear workspace",
    description: "Clear all saved workspace memory notes",
    executeImmediately: true,
    category: "memory",
  },
  {
    id: "memory-set",
    command: "/memory set <key> <note>",
    insertText: "/memory set ",
    description: "Save a working memory note for this chat",
    executeImmediately: false,
    category: "memory",
  },
  {
    id: "memory-set-ws",
    command: "/memory set --workspace <key> <note>",
    insertText: "/memory set --workspace ",
    description: "Save a durable workspace memory note",
    executeImmediately: false,
    category: "memory",
  },
  {
    id: "memory-delete",
    command: "/memory delete <key>",
    insertText: "/memory delete ",
    description: "Delete a working memory note by key",
    executeImmediately: false,
    category: "memory",
  },
];

export type ParsedSlashAction =
  | { kind: "open_memory"; initialScope?: "conversation" | "workspace" }
  | { kind: "clear_memory"; scope: "conversation" | "workspace" }
  | {
      kind: "set_memory";
      scope: "conversation" | "workspace";
      key: string;
      content: string;
    }
  | {
      kind: "delete_memory";
      scope: "conversation" | "workspace";
      key: string;
    }
  | { kind: "error"; message: string };

/**
 * Returns filtered slash command suggestions when the composer starts with `/`.
 * Returns an empty list if the user is typing free-form arguments past a command prefix
 * (e.g. `/memory set active-plan ...`) or when the input does not begin with `/`.
 */
export function filterSlashCommands(input: string): SlashCommandOption[] {
  const trimmedStart = input.trimStart();
  if (!trimmedStart.startsWith("/") || trimmedStart.includes("\n")) {
    return [];
  }
  const needle = trimmedStart.toLowerCase();
  // Once the user is typing arguments after `/memory set ` or `/memory delete `, hide menu.
  if (
    /^\/memory\s+(set|delete)\s+\S+/.test(needle) &&
    !needle.startsWith("/memory set --workspace")
  ) {
    return [];
  }
  if (/^\/memory\s+set\s+--workspace\s+\S+/.test(needle)) {
    return [];
  }
  return SLASH_COMMANDS.filter(
    (cmd) =>
      cmd.command.toLowerCase().includes(needle) ||
      cmd.insertText.toLowerCase().startsWith(needle) ||
      cmd.description.toLowerCase().includes(needle.slice(1)),
  );
}

/**
 * Parses a slash command submitted from the chat composer.
 * Returns `null` if the input is not a recognized `/memory` command prefix.
 */
export function parseSlashCommand(input: string): ParsedSlashAction | null {
  const trimmed = input.trim();
  if (!trimmed.startsWith("/")) return null;

  const lower = trimmed.toLowerCase();
  if (lower === "/memory" || lower === "/memory list") {
    return { kind: "open_memory" };
  }
  if (lower === "/memory list conversation" || lower === "/memory conversation") {
    return { kind: "open_memory", initialScope: "conversation" };
  }
  if (lower === "/memory list workspace" || lower === "/memory workspace") {
    return { kind: "open_memory", initialScope: "workspace" };
  }

  if (lower.startsWith("/memory clear")) {
    const rest = trimmed.slice("/memory clear".length).trim().toLowerCase();
    if (!rest || rest === "conversation" || rest === "chat" || rest === "working") {
      return { kind: "clear_memory", scope: "conversation" };
    }
    if (rest === "workspace" || rest === "repo") {
      return { kind: "clear_memory", scope: "workspace" };
    }
    return {
      kind: "error",
      message: "Usage: /memory clear [conversation|workspace]",
    };
  }

  if (lower.startsWith("/memory set")) {
    let rest = trimmed.slice("/memory set".length).trim();
    let scope: "conversation" | "workspace" = "conversation";
    if (rest.toLowerCase().startsWith("--workspace")) {
      scope = "workspace";
      rest = rest.slice("--workspace".length).trim();
    } else if (rest.toLowerCase().startsWith("--conversation")) {
      scope = "conversation";
      rest = rest.slice("--conversation".length).trim();
    }
    const firstSpace = rest.search(/\s/);
    if (firstSpace === -1) {
      return {
        kind: "error",
        message: "Usage: /memory set [--workspace] <key> <content>",
      };
    }
    const key = rest.slice(0, firstSpace).trim();
    const content = rest.slice(firstSpace).trim();
    if (!key || !content) {
      return {
        kind: "error",
        message: "Usage: /memory set [--workspace] <key> <content>",
      };
    }
    return { kind: "set_memory", scope, key, content };
  }

  if (lower.startsWith("/memory delete") || lower.startsWith("/memory rm")) {
    const prefixLen = lower.startsWith("/memory delete")
      ? "/memory delete".length
      : "/memory rm".length;
    let rest = trimmed.slice(prefixLen).trim();
    let scope: "conversation" | "workspace" = "conversation";
    if (rest.toLowerCase().startsWith("--workspace")) {
      scope = "workspace";
      rest = rest.slice("--workspace".length).trim();
    } else if (rest.toLowerCase().startsWith("--conversation")) {
      scope = "conversation";
      rest = rest.slice("--conversation".length).trim();
    }
    const parts = rest.split(/\s+/).filter(Boolean);
    if (parts.length === 0) {
      return {
        kind: "error",
        message: "Usage: /memory delete <key> [conversation|workspace]",
      };
    }
    const key = parts[0];
    if (parts[1]) {
      const s = parts[1].toLowerCase();
      if (s === "workspace" || s === "repo") {
        scope = "workspace";
      } else if (s === "conversation" || s === "chat" || s === "working") {
        scope = "conversation";
      } else {
        return {
          kind: "error",
          message: `Unknown scope "${parts[1]}". Expected "conversation" or "workspace".`,
        };
      }
    }
    return { kind: "delete_memory", scope, key };
  }

  if (lower.startsWith("/memory")) {
    return {
      kind: "error",
      message:
        "Unknown /memory subcommand. Try /memory, /memory clear [conversation|workspace], /memory set <key> <note>, or /memory delete <key>.",
    };
  }

  return null;
}

interface SlashCommandMenuProps {
  options: SlashCommandOption[];
  selectedIndex: number;
  onSelect: (option: SlashCommandOption) => void;
  onHover: (index: number) => void;
}

export function SlashCommandMenu({
  options,
  selectedIndex,
  onSelect,
  onHover,
}: SlashCommandMenuProps) {
  if (options.length === 0) return null;

  return (
    <div
      role="listbox"
      aria-label="Slash actions"
      className="mb-1.5 rounded-xl border border-zinc-800 bg-zinc-900/95 backdrop-blur shadow-xl overflow-hidden"
    >
      <div className="px-3 py-1.5 border-b border-zinc-800/80 flex items-center justify-between text-[0.625rem] uppercase tracking-wider text-zinc-500">
        <span>Actions</span>
        <span className="hidden sm:inline font-mono normal-case text-zinc-500">
          ↑↓ select · Enter run · Esc close
        </span>
      </div>
      <div className="max-h-56 overflow-y-auto divide-y divide-zinc-800/50">
        {options.map((opt, idx) => {
          const active = idx === selectedIndex;
          const Icon = opt.id.includes("clear")
            ? Eraser
            : opt.id.includes("delete")
              ? Trash2
              : opt.id.includes("set")
                ? Plus
                : Brain;
          return (
            <button
              key={opt.id}
              type="button"
              role="option"
              aria-selected={active}
              onMouseEnter={() => onHover(idx)}
              onMouseDown={(e) => {
                // Keep textarea focus on click/tap
                e.preventDefault();
                onSelect(opt);
              }}
              className={`w-full px-3 py-2 text-left flex items-center justify-between gap-3 transition ${
                active
                  ? "bg-violet-500/15 text-violet-100"
                  : "text-zinc-200 hover:bg-zinc-800/60"
              }`}
            >
              <div className="flex items-center gap-2.5 min-w-0">
                <Icon
                  aria-hidden="true"
                  className={`h-3.5 w-3.5 shrink-0 ${
                    active ? "text-violet-300" : "text-zinc-400"
                  }`}
                />
                <div className="min-w-0">
                  <div className="font-mono text-xs truncate">{opt.command}</div>
                  <div
                    className={`text-[0.6875rem] truncate ${
                      active ? "text-violet-200/80" : "text-zinc-400"
                    }`}
                  >
                    {opt.description}
                  </div>
                </div>
              </div>
              {active && (
                <CornerDownLeft className="h-3 w-3 shrink-0 text-violet-300 hidden sm:block" aria-hidden="true" />
              )}
            </button>
          );
        })}
      </div>
    </div>
  );
}
