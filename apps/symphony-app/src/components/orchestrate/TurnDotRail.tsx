import { useEffect, useRef } from "react";

export interface TurnDotItem {
  id: string;
  preview: string;
}

export interface TurnDotRailProps {
  turns: ReadonlyArray<TurnDotItem>;
  activeIndex: number;
  onJumpToTurn: (turnId: string, index: number) => void;
}

export function TurnDotRail({
  turns,
  activeIndex,
  onJumpToTurn,
}: TurnDotRailProps) {
  const activeButtonRef = useRef<HTMLButtonElement | null>(null);
  const clampedActive = Math.max(0, Math.min(turns.length - 1, activeIndex));

  useEffect(() => {
    activeButtonRef.current?.scrollIntoView({ block: "nearest" });
  }, [clampedActive, turns.length]);

  if (turns.length < 2) {
    return null;
  }

  const gapClass = turns.length > 12 ? "gap-0.5" : "gap-1";

  return (
    <nav
      aria-label="Conversation turns"
      className={`absolute left-1 sm:left-2.5 top-1/2 -translate-y-1/2 z-10 max-h-[70%] overflow-y-auto no-scrollbar py-1.5 px-0.5 flex flex-col items-center ${gapClass}`}
    >
      {turns.map((turn, index) => {
        const isActive = index === clampedActive;
        const label = turn.preview
          ? `Turn ${index + 1}: ${turn.preview}`
          : `Turn ${index + 1}`;
        return (
          <button
            key={turn.id}
            ref={isActive ? activeButtonRef : null}
            type="button"
            onClick={() => onJumpToTurn(turn.id, index)}
            title={label}
            aria-label={`Jump to turn ${index + 1}`}
            aria-current={isActive ? "step" : undefined}
            className="group p-1 rounded-full flex items-center justify-center shrink-0 cursor-pointer focus:outline-none"
          >
            <span
              className={`block rounded-full transition-all duration-150 ${
                isActive
                  ? "w-1.5 h-3.5 bg-violet-400"
                  : "w-1.5 h-1.5 bg-zinc-700 group-hover:bg-zinc-400"
              }`}
            />
          </button>
        );
      })}
    </nav>
  );
}
