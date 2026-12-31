import { useState } from "react";
import { Check, ShieldAlert, ShieldCheck, X } from "lucide-react";
import type {
  PermissionApproval,
  PermissionApprovalStatus,
  PermissionMatcher,
} from "../../types";

interface ApprovalQueueCardProps {
  approvals: PermissionApproval[];
  busy?: boolean;
  hasRunningSiblingSubagents?: boolean;
  onResolve: (
    approval: PermissionApproval,
    status: PermissionApprovalStatus,
  ) => void | Promise<void>;
}

export function formatPermissionMatcher(matcher: PermissionMatcher): string {
  switch (matcher.kind) {
    case "file": {
      const actions =
        matcher.actions.length > 0 ? matcher.actions.join(",") : "*";
      return `file(${actions}: ${matcher.glob})`;
    }
    case "command": {
      const parts = [matcher.program, ...matcher.args_prefix].filter(Boolean);
      return `command(${parts.join(" ")} *)`;
    }
    case "web": {
      const actions =
        matcher.actions.length > 0 ? matcher.actions.join(",") : "*";
      return matcher.domain_glob
        ? `web(${actions}: ${matcher.domain_glob})`
        : `web(${actions})`;
    }
    case "mcp":
      return `mcp(${matcher.server}:${matcher.tool_glob})`;
    case "memory": {
      const actions =
        matcher.actions.length > 0 ? matcher.actions.join(",") : "*";
      return matcher.scope
        ? `memory(${actions}: ${matcher.scope})`
        : `memory(${actions})`;
    }
    case "orchestration": {
      const actions =
        matcher.actions.length > 0 ? matcher.actions.join(",") : "*";
      return `orchestration(${actions})`;
    }
    case "tool":
      return `tool(${matcher.name})`;
  }
}

function formatApprovalDetail(approval: PermissionApproval): string {
  const args = approval.arguments ?? {};
  if (approval.tool_name === "run_command" && Array.isArray(args.argv)) {
    const tokens = args.argv.filter((v): v is string => typeof v === "string");
    if (tokens.length > 0) {
      return tokens.join(" ");
    }
  }
  if (approval.tool_name === "file") {
    const action = typeof args.action === "string" ? args.action : "op";
    const path = typeof args.path === "string" ? args.path : "";
    if (action === "move" && typeof args.dest_path === "string") {
      return `${action} ${path} -> ${args.dest_path}`;
    }
    return `${action} ${path}`.trim();
  }
  if (approval.tool_name === "web") {
    const action = typeof args.action === "string" ? args.action : "";
    if (action === "fetch" && typeof args.url === "string") {
      return args.url;
    }
    if (action === "search" && typeof args.query === "string") {
      const source =
        typeof args.source === "string" && args.source !== "web"
          ? `[${args.source}] `
          : "";
      return `${source}${args.query}`;
    }
  }
  if (approval.tool_name === "fetch_url" && typeof args.url === "string") {
    return args.url;
  }
  if (approval.tool_name === "web_search" && typeof args.query === "string") {
    return args.query;
  }
  return approval.summary;
}

export function ApprovalQueueCard({
  approvals,
  busy = false,
  hasRunningSiblingSubagents = false,
  onResolve,
}: ApprovalQueueCardProps) {
  const [submittingId, setSubmittingId] = useState<string | null>(null);
  const pending = approvals.filter((a) => a.status === "pending");

  if (pending.length === 0) {
    return null;
  }

  const current = pending[0];
  const isWorking = busy || submittingId === current.id;
  const detail = formatApprovalDetail(current);
  const currentArgs = current.arguments ?? {};
  const commandArgv =
    current.tool_name === "run_command" && Array.isArray(currentArgs.argv)
      ? currentArgs.argv.filter((v): v is string => typeof v === "string")
      : null;
  const commandCwd =
    typeof currentArgs.cwd === "string" && currentArgs.cwd.trim()
      ? currentArgs.cwd.trim()
      : ".";
  const commandTimeout =
    typeof currentArgs.timeout_secs === "number"
      ? currentArgs.timeout_secs
      : null;
  const suggestedText = current.suggested_rule
    ? formatPermissionMatcher(current.suggested_rule)
    : null;

  const handleAction = async (status: PermissionApprovalStatus) => {
    if (isWorking) return;
    setSubmittingId(current.id);
    try {
      await onResolve(current, status);
    } finally {
      setSubmittingId(null);
    }
  };

  return (
    <div
      className="max-w-3xl mx-auto mb-2 rounded-2xl border border-amber-500/35 bg-zinc-900 overflow-hidden shadow-lg shadow-black/25"
      role="region"
      aria-label="Permission approval required"
    >
      {/* Header */}
      <div className="flex items-center justify-between gap-2 px-3.5 sm:px-4 py-2.5 border-b border-zinc-800 bg-zinc-900/95">
        <div className="flex items-center gap-2 min-w-0">
          <span
            className="h-2 w-2 rounded-full bg-amber-400 animate-pulse shrink-0"
            aria-hidden="true"
          />
          <ShieldAlert
            className="h-3.5 w-3.5 text-amber-300 shrink-0"
            aria-hidden="true"
          />
          <span className="text-xs font-semibold text-zinc-100 truncate">
            Approval required
          </span>
          {current.subagent_role && (
            <span className="inline-flex items-center rounded-md border border-violet-400/35 bg-violet-500/15 px-1.5 py-0.5 text-[0.625rem] font-mono text-violet-200 shrink-0">
              Subagent · {current.subagent_role}
            </span>
          )}
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {current.subagent_role && hasRunningSiblingSubagents && (
            <span className="hidden sm:inline text-[0.6875rem] font-mono text-zinc-400">
              Paused · sibling still running
            </span>
          )}
          {pending.length > 1 && (
            <span className="text-[0.6875rem] font-mono text-zinc-400 tabular-nums">
              1 of {pending.length}
            </span>
          )}
          <button
            type="button"
            disabled={isWorking}
            onClick={() => void handleAction("denied")}
            aria-label="Deny this action"
            title="Deny this action"
            className="touch-target h-8 w-8 rounded-full flex items-center justify-center text-zinc-400 hover:text-rose-300 hover:bg-zinc-800 transition-colors disabled:opacity-50"
          >
            <X className="h-3.5 w-3.5" aria-hidden="true" />
          </button>
        </div>
      </div>

      {/* Body */}
      <div className="px-3.5 sm:px-4 py-3 space-y-2.5">
        <div className="flex items-center gap-2 flex-wrap">
          <span className="inline-flex items-center rounded-md bg-amber-500/15 border border-amber-400/30 px-2 py-0.5 text-[0.6875rem] font-mono text-amber-300">
            {current.tool_name}
          </span>
          <span className="text-xs text-zinc-300 truncate">
            {current.summary}
          </span>
        </div>

        <div className="rounded-xl border border-zinc-800 bg-zinc-950 px-3 py-2.5 overflow-x-auto">
          {commandArgv && commandArgv.length > 0 ? (
            <div className="space-y-2">
              <div className="flex flex-wrap items-center gap-1.5">
                {commandArgv.map((tok, idx) => (
                  <span
                    key={`${idx}-${tok}`}
                    className={`inline-flex items-center rounded-md border px-2 py-0.5 font-mono text-xs break-all ${
                      idx === 0
                        ? "border-violet-400/40 bg-violet-500/15 text-violet-200 font-semibold"
                        : "border-zinc-800 bg-zinc-900 text-zinc-100"
                    }`}
                  >
                    {tok}
                  </span>
                ))}
              </div>
              <div className="flex flex-wrap items-center gap-x-4 gap-y-1 pt-1.5 border-t border-zinc-800/80 text-[0.6875rem] font-mono text-zinc-400">
                <span>
                  cwd: <span className="text-zinc-200">{commandCwd}</span>
                </span>
                {commandTimeout !== null && (
                  <span>
                    timeout:{" "}
                    <span className="text-zinc-200">{commandTimeout}s</span>
                  </span>
                )}
                <span>
                  shell: <span className="text-zinc-200">none (argv)</span>
                </span>
              </div>
            </div>
          ) : (
            <code className="text-xs font-mono text-zinc-100 whitespace-pre-wrap break-all">
              {detail}
            </code>
          )}
        </div>

        <div className="space-y-1 text-[0.6875rem]">
          <p className="text-zinc-400">
            <span className="text-zinc-500">Reason: </span>
            {current.reason}
          </p>
          {suggestedText && (
            <p className="text-zinc-500 flex items-center gap-1.5 flex-wrap">
              <span>Rule if saved:</span>
              <code className="rounded-md bg-zinc-800/80 border border-zinc-700/80 px-1.5 py-0.5 font-mono text-[0.625rem] text-zinc-200">
                {suggestedText}
              </code>
            </p>
          )}
        </div>
      </div>

      {/* Actions */}
      <div className="px-3.5 sm:px-4 py-2.5 border-t border-zinc-800 bg-zinc-900/80 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2">
        <button
          type="button"
          disabled={isWorking}
          onClick={() => void handleAction("denied")}
          className="order-3 sm:order-1 inline-flex items-center justify-center gap-1.5 min-h-10 rounded-full border border-rose-500/30 bg-rose-500/10 hover:bg-rose-500/20 px-4 py-2 text-xs font-medium text-rose-300 transition-colors disabled:opacity-50"
        >
          <X className="h-3.5 w-3.5" />
          Deny
        </button>

        <div className="order-1 sm:order-2 grid grid-cols-2 sm:flex sm:items-center gap-2">
          <button
            type="button"
            disabled={isWorking}
            onClick={() => void handleAction("approved_once")}
            className="col-span-2 sm:col-span-1 inline-flex items-center justify-center gap-1.5 min-h-10 rounded-full bg-emerald-600 hover:bg-emerald-500 px-4 py-2 text-xs font-semibold text-white transition-colors disabled:opacity-50"
          >
            <Check className="h-3.5 w-3.5" />
            Allow once
          </button>
          <button
            type="button"
            disabled={isWorking}
            onClick={() => void handleAction("approved_session")}
            className="inline-flex items-center justify-center gap-1.5 min-h-10 rounded-full border border-zinc-700 bg-zinc-800 hover:bg-zinc-700 px-4 py-2 text-xs font-medium text-zinc-100 transition-colors disabled:opacity-50"
          >
            Session
          </button>
          {suggestedText && (
            <button
              type="button"
              disabled={isWorking}
              onClick={() => void handleAction("approved_workspace")}
              title={`Save workspace rule: ${suggestedText}`}
              className="inline-flex items-center justify-center gap-1.5 min-h-10 rounded-full border border-violet-400/35 bg-violet-500/15 hover:bg-violet-500/25 px-4 py-2 text-xs font-medium text-violet-200 transition-colors disabled:opacity-50"
            >
              <ShieldCheck className="h-3.5 w-3.5" />
              Workspace
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
