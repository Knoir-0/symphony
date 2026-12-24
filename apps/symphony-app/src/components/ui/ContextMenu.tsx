import React, {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  ClipboardPaste,
  Code2,
  Copy,
  Redo2,
  Scissors,
  TextSelect,
  Undo2,
  type LucideIcon,
} from "lucide-react";
import { openDevtools } from "../../api/core";
import {
  BACK_PRIORITY,
  useAndroidBackHandler,
} from "../../hooks/useAndroidBackHandler";

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

const VIEWPORT_MARGIN = 8;

type EditableElement = HTMLInputElement | HTMLTextAreaElement | HTMLElement;

interface MenuItemDef {
  id: string;
  label: string;
  shortcut?: string;
  icon: LucideIcon;
  disabled?: boolean;
  onSelect: () => void | Promise<void>;
}

interface MenuState {
  x: number;
  y: number;
  groups: MenuItemDef[][];
}

function isAndroidDevice(): boolean {
  return (
    typeof navigator !== "undefined" && /Android/i.test(navigator.userAgent)
  );
}

function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /(Mac|iPhone|iPad|iPod)/i.test(
    navigator.platform || navigator.userAgent,
  );
}

function findEditableTarget(target: EventTarget | null): EditableElement | null {
  const element =
    target instanceof Element
      ? target
      : target instanceof Node
        ? target.parentElement
        : null;

  if (!element) return null;

  if (element instanceof HTMLTextAreaElement) {
    return element;
  }

  if (
    element instanceof HTMLInputElement &&
    !NON_TEXT_INPUT_TYPES.has(element.type)
  ) {
    return element;
  }

  const editableAncestor = element.closest("[contenteditable]");
  if (editableAncestor instanceof HTMLElement && editableAncestor.isContentEditable) {
    return editableAncestor;
  }

  return null;
}

function isEditableReadOnly(el: EditableElement): boolean {
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    return el.disabled || el.readOnly;
  }
  return !el.isContentEditable;
}

function getEditableSelectionInfo(el: EditableElement): {
  hasSelection: boolean;
  hasContent: boolean;
  selectedText: string;
} {
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    const hasContent = el.value.length > 0;
    try {
      const start = el.selectionStart;
      const end = el.selectionEnd;
      if (start !== null && end !== null && start !== end) {
        return {
          hasSelection: true,
          hasContent,
          selectedText: el.value.slice(start, end),
        };
      }
    } catch {
      // Some input types may not expose selectionStart/selectionEnd.
    }
    const sel = window.getSelection();
    const selectedText = sel && !sel.isCollapsed ? sel.toString() : "";
    return {
      hasSelection: selectedText.length > 0,
      hasContent,
      selectedText,
    };
  }

  const sel = window.getSelection();
  const selectedText = sel && !sel.isCollapsed ? sel.toString() : "";
  return {
    hasSelection: selectedText.length > 0,
    hasContent: (el.textContent?.length ?? 0) > 0,
    selectedText,
  };
}

function getNonEditableSelectionText(target: EventTarget | null): string {
  const selection = window.getSelection();
  if (
    !selection ||
    selection.isCollapsed ||
    selection.toString().length === 0 ||
    !(target instanceof Node) ||
    !selection.containsNode(target, true)
  ) {
    return "";
  }
  return selection.toString();
}

function insertTextIntoEditable(el: EditableElement, text: string): void {
  el.focus({ preventScroll: true });
  const inserted = document.execCommand("insertText", false, text);
  if (inserted) return;

  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    try {
      const start = el.selectionStart ?? el.value.length;
      const end = el.selectionEnd ?? el.value.length;
      el.setRangeText(text, start, end, "end");
      el.dispatchEvent(new Event("input", { bubbles: true }));
    } catch {
      // Ignore if input type does not support range manipulation.
    }
  }
}

export function ContextMenuProvider({
  children,
}: {
  children: React.ReactNode;
}) {
  const [menu, setMenu] = useState<MenuState | null>(null);
  const [position, setPosition] = useState<{ x: number; y: number } | null>(
    null,
  );
  const [activeIndex, setActiveIndex] = useState<number>(-1);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const flatItems = useMemo(
    () => (menu ? menu.groups.flat() : []),
    [menu],
  );

  const closeMenu = useCallback(() => {
    setMenu(null);
    setPosition(null);
    setActiveIndex(-1);
  }, []);

  useEffect(() => {
    if (isAndroidDevice()) {
      return;
    }

    const mac = isMacPlatform();
    const isDev = import.meta.env.DEV;

    const handleContextMenu = (event: MouseEvent) => {
      event.preventDefault();

      const editable = findEditableTarget(event.target);
      const groups: MenuItemDef[][] = [];

      if (editable) {
        const readOnly = isEditableReadOnly(editable);
        const { hasSelection, hasContent, selectedText } =
          getEditableSelectionInfo(editable);

        groups.push([
          {
            id: "undo",
            label: "Undo",
            shortcut: mac ? "⌘Z" : "Ctrl+Z",
            icon: Undo2,
            disabled: readOnly,
            onSelect: () => {
              editable.focus({ preventScroll: true });
              document.execCommand("undo");
            },
          },
          {
            id: "redo",
            label: "Redo",
            shortcut: mac ? "⇧⌘Z" : "Ctrl+Y",
            icon: Redo2,
            disabled: readOnly,
            onSelect: () => {
              editable.focus({ preventScroll: true });
              document.execCommand("redo");
            },
          },
        ]);

        groups.push([
          {
            id: "cut",
            label: "Cut",
            shortcut: mac ? "⌘X" : "Ctrl+X",
            icon: Scissors,
            disabled: readOnly || !hasSelection,
            onSelect: async () => {
              editable.focus({ preventScroll: true });
              const ok = document.execCommand("cut");
              if (!ok && selectedText && navigator.clipboard?.writeText) {
                try {
                  await navigator.clipboard.writeText(selectedText);
                } catch {
                  // Ignore clipboard write errors.
                }
              }
            },
          },
          {
            id: "copy",
            label: "Copy",
            shortcut: mac ? "⌘C" : "Ctrl+C",
            icon: Copy,
            disabled: !hasSelection,
            onSelect: async () => {
              editable.focus({ preventScroll: true });
              const ok = document.execCommand("copy");
              if (!ok && selectedText && navigator.clipboard?.writeText) {
                try {
                  await navigator.clipboard.writeText(selectedText);
                } catch {
                  // Ignore clipboard write errors.
                }
              }
            },
          },
          {
            id: "paste",
            label: "Paste",
            shortcut: mac ? "⌘V" : "Ctrl+V",
            icon: ClipboardPaste,
            disabled: readOnly,
            onSelect: async () => {
              editable.focus({ preventScroll: true });
              if (navigator.clipboard?.readText) {
                try {
                  const text = await navigator.clipboard.readText();
                  if (text.length > 0) {
                    insertTextIntoEditable(editable, text);
                  }
                  return;
                } catch {
                  // Fall back to execCommand("paste") if Clipboard API is restricted.
                }
              }
              document.execCommand("paste");
            },
          },
        ]);

        groups.push([
          {
            id: "select-all",
            label: "Select All",
            shortcut: mac ? "⌘A" : "Ctrl+A",
            icon: TextSelect,
            disabled: !hasContent,
            onSelect: () => {
              editable.focus({ preventScroll: true });
              if (
                editable instanceof HTMLInputElement ||
                editable instanceof HTMLTextAreaElement
              ) {
                editable.select();
              } else {
                document.execCommand("selectAll");
              }
            },
          },
        ]);
      } else {
        const selectedText = getNonEditableSelectionText(event.target);
        if (selectedText.length > 0) {
          groups.push([
            {
              id: "copy",
              label: "Copy",
              shortcut: mac ? "⌘C" : "Ctrl+C",
              icon: Copy,
              onSelect: async () => {
                const ok = document.execCommand("copy");
                if (!ok && navigator.clipboard?.writeText) {
                  try {
                    await navigator.clipboard.writeText(selectedText);
                  } catch {
                    // Ignore clipboard write errors.
                  }
                }
              },
            },
          ]);
        }
      }

      if (isDev) {
        groups.push([
          {
            id: "inspect",
            label: "Inspect Element",
            icon: Code2,
            onSelect: () => {
              void openDevtools();
            },
          },
        ]);
      }

      if (groups.length === 0) {
        closeMenu();
        return;
      }

      setActiveIndex(-1);
      setPosition(null);
      setMenu({
        x: event.clientX,
        y: event.clientY,
        groups,
      });
    };

    document.addEventListener("contextmenu", handleContextMenu);
    return () => {
      document.removeEventListener("contextmenu", handleContextMenu);
    };
  }, [closeMenu]);

  useLayoutEffect(() => {
    if (!menu || !menuRef.current) return;
    const rect = menuRef.current.getBoundingClientRect();
    const maxX = Math.max(
      VIEWPORT_MARGIN,
      window.innerWidth - rect.width - VIEWPORT_MARGIN,
    );
    const maxY = Math.max(
      VIEWPORT_MARGIN,
      window.innerHeight - rect.height - VIEWPORT_MARGIN,
    );
    setPosition({
      x: Math.min(Math.max(menu.x, VIEWPORT_MARGIN), maxX),
      y: Math.min(Math.max(menu.y, VIEWPORT_MARGIN), maxY),
    });
  }, [menu]);

  useAndroidBackHandler(
    Boolean(menu),
    () => {
      closeMenu();
    },
    BACK_PRIORITY.POPOVER,
  );

  useEffect(() => {
    if (!menu) return;

    const handlePointerDown = (event: MouseEvent) => {
      if (
        menuRef.current &&
        event.target instanceof Node &&
        menuRef.current.contains(event.target)
      ) {
        return;
      }
      closeMenu();
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        closeMenu();
        return;
      }

      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const enabledIndices = flatItems
          .map((item, idx) => (item.disabled ? -1 : idx))
          .filter((idx) => idx !== -1);
        if (enabledIndices.length === 0) return;

        const currentPos = enabledIndices.indexOf(activeIndex);
        if (event.key === "ArrowDown") {
          const nextPos =
            currentPos === -1 ? 0 : (currentPos + 1) % enabledIndices.length;
          setActiveIndex(enabledIndices[nextPos]);
        } else {
          const prevPos =
            currentPos === -1
              ? enabledIndices.length - 1
              : (currentPos - 1 + enabledIndices.length) %
                enabledIndices.length;
          setActiveIndex(enabledIndices[prevPos]);
        }
        return;
      }

      if (event.key === "Enter" && activeIndex >= 0) {
        const item = flatItems[activeIndex];
        if (item && !item.disabled) {
          event.preventDefault();
          closeMenu();
          void item.onSelect();
        }
      }
    };

    const handleDismiss = () => closeMenu();

    window.addEventListener("mousedown", handlePointerDown, true);
    window.addEventListener("keydown", handleKeyDown, true);
    window.addEventListener("scroll", handleDismiss, true);
    window.addEventListener("resize", handleDismiss);
    window.addEventListener("blur", handleDismiss);

    return () => {
      window.removeEventListener("mousedown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown, true);
      window.removeEventListener("scroll", handleDismiss, true);
      window.removeEventListener("resize", handleDismiss);
      window.removeEventListener("blur", handleDismiss);
    };
  }, [menu, flatItems, activeIndex, closeMenu]);

  let runningIndex = -1;

  return (
    <>
      {children}
      {menu &&
        createPortal(
          <div
            ref={menuRef}
            role="menu"
            aria-label="Context menu"
            style={{
              left: position ? `${position.x}px` : `${menu.x}px`,
              top: position ? `${position.y}px` : `${menu.y}px`,
              visibility: position ? "visible" : "hidden",
            }}
            className="fixed z-[9999] min-w-[212px] select-none rounded-xl border border-zinc-800 bg-zinc-900/95 p-1.5 shadow-2xl shadow-black/40 backdrop-blur-md"
            onContextMenu={(e) => e.preventDefault()}
          >
            {menu.groups.map((group, groupIdx) => (
              <React.Fragment key={groupIdx}>
                {groupIdx > 0 && (
                  <div role="separator" className="my-1 h-px bg-zinc-800" />
                )}
                {group.map((item) => {
                  runningIndex += 1;
                  const itemIndex = runningIndex;
                  const Icon = item.icon;
                  const isActive = itemIndex === activeIndex && !item.disabled;

                  return (
                    <button
                      key={item.id}
                      type="button"
                      role="menuitem"
                      disabled={item.disabled}
                      onMouseDown={(e) => e.preventDefault()}
                      onMouseEnter={() => {
                        if (!item.disabled) setActiveIndex(itemIndex);
                      }}
                      onMouseLeave={() => {
                        if (activeIndex === itemIndex) setActiveIndex(-1);
                      }}
                      onClick={() => {
                        if (item.disabled) return;
                        closeMenu();
                        void item.onSelect();
                      }}
                      className={`flex w-full items-center justify-between gap-4 rounded-lg px-2.5 py-1.5 text-left text-[0.8125rem] transition-colors ${
                        item.disabled
                          ? "cursor-default text-zinc-600"
                          : isActive
                            ? "bg-zinc-800 text-zinc-50"
                            : "text-zinc-200 hover:bg-zinc-800 hover:text-zinc-50"
                      }`}
                    >
                      <span className="flex items-center gap-2.5">
                        <Icon
                          aria-hidden="true"
                          className={`h-3.5 w-3.5 shrink-0 ${
                            item.disabled ? "text-zinc-600" : "text-zinc-400"
                          }`}
                        />
                        <span>{item.label}</span>
                      </span>
                      {item.shortcut && (
                        <span
                          className={`text-[0.6875rem] tracking-wide ${
                            item.disabled ? "text-zinc-700" : "text-zinc-500"
                          }`}
                        >
                          {item.shortcut}
                        </span>
                      )}
                    </button>
                  );
                })}
              </React.Fragment>
            ))}
          </div>,
          document.body,
        )}
    </>
  );
}
