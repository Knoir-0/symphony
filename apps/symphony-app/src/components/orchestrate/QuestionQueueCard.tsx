import { useEffect, useMemo, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  HelpCircle,
  Send,
  X,
} from "lucide-react";
import type { GoalQuestion, GoalQuestionAnswerInput } from "../../types";

interface QuestionDraft {
  selected: string[];
  customText: string;
}

interface QuestionQueueCardProps {
  questions: GoalQuestion[];
  busy?: boolean;
  onSubmitAnswers: (answers: GoalQuestionAnswerInput[]) => void | Promise<void>;
  onDismiss: () => void | Promise<void>;
}

function isDraftAnswered(draft: QuestionDraft | undefined): boolean {
  if (!draft) return false;
  return draft.selected.length > 0 || draft.customText.trim().length > 0;
}

export function QuestionQueueCard({
  questions,
  busy = false,
  onSubmitAnswers,
  onDismiss,
}: QuestionQueueCardProps) {
  const [activeIndex, setActiveIndex] = useState(0);
  const [drafts, setDrafts] = useState<Record<string, QuestionDraft>>({});
  const [collapsed, setCollapsed] = useState(false);

  const questionKey = useMemo(
    () => JSON.stringify(questions.map((q) => q.id)),
    [questions],
  );

  // Reset active step, expand, and prune stale draft entries whenever the pending batch changes.
  useEffect(() => {
    setActiveIndex(0);
    setCollapsed(false);
    const validIds = JSON.parse(questionKey) as string[];
    setDrafts((prev) => {
      const next: Record<string, QuestionDraft> = {};
      for (const id of validIds) {
        if (prev[id]) {
          next[id] = prev[id];
        }
      }
      return next;
    });
  }, [questionKey]);

  if (questions.length === 0) {
    return null;
  }

  const clampedIndex = Math.min(activeIndex, questions.length - 1);
  const current = questions[clampedIndex];
  const currentDraft: QuestionDraft = drafts[current.id] ?? {
    selected: [],
    customText: "",
  };

  const answeredCount = questions.filter((q) =>
    isDraftAnswered(drafts[q.id]),
  ).length;
  const allAnswered = answeredCount === questions.length;
  const hasMultiple = questions.length > 1;
  const isLast = clampedIndex === questions.length - 1;

  const updateDraft = (
    questionId: string,
    updater: (prev: QuestionDraft) => QuestionDraft,
  ) => {
    setDrafts((prev) => {
      const existing = prev[questionId] ?? { selected: [], customText: "" };
      return { ...prev, [questionId]: updater(existing) };
    });
  };

  const handleToggleOption = (label: string) => {
    if (busy) return;
    if (current.multi_select) {
      updateDraft(current.id, (prev) => {
        const exists = prev.selected.includes(label);
        return {
          ...prev,
          selected: exists
            ? prev.selected.filter((item) => item !== label)
            : [...prev.selected, label],
        };
      });
    } else {
      updateDraft(current.id, (prev) => ({
        selected: prev.selected[0] === label ? [] : [label],
        customText: prev.selected[0] === label ? prev.customText : "",
      }));
    }
  };

  const handleCustomTextChange = (value: string) => {
    if (busy) return;
    updateDraft(current.id, (prev) => ({
      selected: !current.multi_select && value.trim().length > 0 ? [] : prev.selected,
      customText: value,
    }));
  };

  const handleAdvanceOrSubmit = () => {
    if (busy) return;
    if (!isLast) {
      setActiveIndex((idx) => Math.min(idx + 1, questions.length - 1));
      return;
    }
    if (!allAnswered) {
      const firstUnanswered = questions.findIndex(
        (q) => !isDraftAnswered(drafts[q.id]),
      );
      if (firstUnanswered >= 0) {
        setActiveIndex(firstUnanswered);
      }
      return;
    }
    const payload: GoalQuestionAnswerInput[] = questions.map((q) => {
      const d = drafts[q.id] ?? { selected: [], customText: "" };
      const custom = d.customText.trim();
      return {
        question_id: q.id,
        selected_options: d.selected,
        custom_answer: custom.length > 0 ? custom : null,
      };
    });
    void onSubmitAnswers(payload);
  };

  if (collapsed) {
    return (
      <div
        className="max-w-3xl mx-auto mb-2"
        role="region"
        aria-label="Agent questions"
      >
        <button
          type="button"
          onClick={() => setCollapsed(false)}
          aria-expanded={false}
          title="Show agent questions"
          className="w-full flex items-center justify-between gap-2 px-3.5 sm:px-4 py-2.5 min-h-11 rounded-2xl border border-violet-500/35 bg-zinc-900 hover:border-violet-400/55 hover:bg-zinc-900/95 shadow-lg shadow-black/25 transition text-left"
        >
          <span className="flex items-center gap-2 min-w-0">
            <span
              className="h-2 w-2 rounded-full bg-violet-400 animate-pulse shrink-0"
              aria-hidden="true"
            />
            <HelpCircle
              className="h-3.5 w-3.5 text-violet-300 shrink-0"
              aria-hidden="true"
            />
            <span className="text-xs font-semibold text-zinc-100 truncate">
              Agent needs your input
            </span>
            <span className="text-[0.6875rem] font-mono text-zinc-400 shrink-0">
              {answeredCount}/{questions.length} answered
            </span>
          </span>
          <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-full text-[0.6875rem] font-medium bg-violet-500/15 border border-violet-400/35 text-violet-200 shrink-0">
            <ChevronUp className="h-3 w-3" aria-hidden="true" />
            <span>Show</span>
          </span>
        </button>
      </div>
    );
  }

  return (
    <div
      className="max-w-3xl mx-auto mb-2 rounded-2xl border border-violet-500/35 bg-zinc-900 overflow-hidden shadow-lg shadow-black/25"
      role="region"
      aria-label="Agent questions"
    >
      {/* Header */}
      <div className="flex items-center justify-between gap-2 px-3.5 sm:px-4 py-2.5 border-b border-zinc-800 bg-zinc-900/95">
        <div className="flex items-center gap-2 min-w-0">
          <span
            className="h-2 w-2 rounded-full bg-violet-400 animate-pulse shrink-0"
            aria-hidden="true"
          />
          <HelpCircle
            className="h-3.5 w-3.5 text-violet-300 shrink-0"
            aria-hidden="true"
          />
          <span className="text-xs font-semibold text-zinc-100 truncate">
            Agent needs your input
          </span>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {hasMultiple && (
            <div
              className="flex items-center gap-1"
              role="tablist"
              aria-label="Question steps"
            >
              {questions.map((q, idx) => {
                const answered = isDraftAnswered(drafts[q.id]);
                const active = idx === clampedIndex;
                return (
                  <button
                    key={q.id}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    onClick={() => setActiveIndex(idx)}
                    disabled={busy}
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[0.6875rem] font-mono transition border ${
                      active
                        ? "bg-violet-500/20 border-violet-400/45 text-violet-200 font-semibold"
                        : answered
                          ? "bg-emerald-500/10 border-emerald-400/30 text-emerald-300 hover:bg-emerald-500/15"
                          : "bg-zinc-950/70 border-zinc-800 text-zinc-400 hover:border-zinc-700 hover:text-zinc-200"
                    }`}
                  >
                    <span>{idx + 1}</span>
                    {answered && (
                      <Check className="h-2.5 w-2.5" aria-hidden="true" />
                    )}
                  </button>
                );
              })}
            </div>
          )}
          <button
            type="button"
            onClick={() => setCollapsed(true)}
            disabled={busy}
            title="Hide questions to read chat"
            aria-label="Hide questions"
            aria-expanded={true}
            className="touch-target inline-flex items-center gap-1 px-2 py-1 rounded-full text-[0.6875rem] text-zinc-300 hover:text-zinc-100 hover:bg-zinc-800 transition disabled:opacity-50"
          >
            <ChevronDown className="h-3 w-3" aria-hidden="true" />
            <span className="hidden sm:inline">Hide</span>
          </button>
          <button
            type="button"
            onClick={() => void onDismiss()}
            disabled={busy}
            title="Dismiss questions"
            aria-label="Dismiss questions"
            className="touch-target inline-flex items-center gap-1 px-2 py-1 rounded-full text-[0.6875rem] text-zinc-400 hover:text-rose-200 hover:bg-rose-500/15 transition disabled:opacity-50"
          >
            <X className="h-3 w-3" aria-hidden="true" />
            <span className="hidden sm:inline">Dismiss</span>
          </button>
        </div>
      </div>

      {/* Body */}
      <div className="px-3.5 sm:px-4 py-3 space-y-2.5 max-h-[45dvh] overflow-y-auto">
        <div className="space-y-1">
          <div className="text-[0.6875rem] uppercase tracking-wider text-zinc-400 font-medium">
            {hasMultiple ? `${clampedIndex + 1} of ${questions.length} · ` : ""}
            {current.options.length === 0
              ? "Free-text reply"
              : current.multi_select
                ? "Select all that apply"
                : "Select one or reply below"}
          </div>
          <p className="text-sm font-medium text-zinc-100 leading-relaxed">
            {current.question}
          </p>
        </div>

        {current.options.length > 0 && (
          <div className="space-y-1.5">
            {current.options.map((opt) => {
              const selected = currentDraft.selected.includes(opt.label);
              return (
                <button
                  key={opt.label}
                  type="button"
                  disabled={busy}
                  onClick={() => handleToggleOption(opt.label)}
                  className={`w-full text-left flex items-start gap-2.5 px-3 py-2.5 rounded-xl border transition ${
                    selected
                      ? "bg-violet-500/15 border-violet-400/45 text-violet-100"
                      : "bg-zinc-950/60 border-zinc-800 text-zinc-200 hover:border-zinc-700 hover:bg-zinc-950/90"
                  } disabled:opacity-50`}
                >
                  <span
                    className={`mt-0.5 h-4 w-4 shrink-0 flex items-center justify-center border transition ${
                      current.multi_select ? "rounded" : "rounded-full"
                    } ${
                      selected
                        ? "bg-violet-600 border-violet-500 text-white"
                        : "border-zinc-600 bg-zinc-900"
                    }`}
                    aria-hidden="true"
                  >
                    {selected &&
                      (current.multi_select ? (
                        <Check className="h-3 w-3" />
                      ) : (
                        <span className="h-1.5 w-1.5 rounded-full bg-white" />
                      ))}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="block text-xs font-medium leading-snug">
                      {opt.label}
                    </span>
                    {opt.description && (
                      <span className="block text-[0.6875rem] text-zinc-400 mt-0.5 leading-snug">
                        {opt.description}
                      </span>
                    )}
                  </span>
                </button>
              );
            })}
          </div>
        )}

        <div>
          <input
            type="text"
            value={currentDraft.customText}
            onChange={(e) => handleCustomTextChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                if (isDraftAnswered(currentDraft)) {
                  handleAdvanceOrSubmit();
                }
              }
            }}
            disabled={busy}
            placeholder={
              current.options.length > 0
                ? "Other / custom reply..."
                : "Type your answer..."
            }
            aria-label="Custom reply"
            className="w-full rounded-xl border border-zinc-800 bg-zinc-950/75 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:outline-none focus:border-violet-500/70 focus:ring-1 focus:ring-violet-500/25 transition disabled:opacity-50"
          />
        </div>
      </div>

      {/* Footer */}
      <div className="flex items-center justify-between gap-2 px-3.5 sm:px-4 py-2.5 border-t border-zinc-800 bg-zinc-950/50">
        <div>
          {hasMultiple && clampedIndex > 0 ? (
            <button
              type="button"
              disabled={busy}
              onClick={() => setActiveIndex((idx) => Math.max(0, idx - 1))}
              className="inline-flex items-center gap-1 min-h-10 px-3.5 py-2 rounded-full text-xs text-zinc-300 hover:text-zinc-100 hover:bg-zinc-800 transition disabled:opacity-50"
            >
              <ChevronLeft className="h-3.5 w-3.5" aria-hidden="true" />
              Previous
            </button>
          ) : (
            <span className="text-[0.6875rem] text-zinc-500 font-mono">
              {answeredCount}/{questions.length} answered
            </span>
          )}
        </div>
        <div className="flex items-center gap-2">
          {hasMultiple && !isLast ? (
            <button
              type="button"
              disabled={busy || !isDraftAnswered(currentDraft)}
              onClick={() =>
                setActiveIndex((idx) => Math.min(idx + 1, questions.length - 1))
              }
              className="inline-flex items-center gap-1 min-h-10 px-4 py-2 rounded-full text-xs font-medium bg-zinc-800 hover:bg-zinc-700 text-zinc-100 transition disabled:opacity-40"
            >
              Next
              <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          ) : null}
          {(isLast || allAnswered) && (
            <button
              type="button"
              disabled={busy || !allAnswered}
              onClick={handleAdvanceOrSubmit}
              className="inline-flex items-center gap-1.5 min-h-10 px-4 py-2 rounded-full text-xs font-medium bg-violet-600 hover:bg-violet-500 text-white transition disabled:opacity-40"
            >
              <Send className="h-3 w-3" aria-hidden="true" />
              {busy ? "Submitting..." : "Submit & Continue"}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
