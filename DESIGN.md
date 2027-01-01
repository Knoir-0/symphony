# Symphony Design System

This document outlines the current design language, visual tokens, layout architecture, and component patterns implemented in the Symphony application (`apps/symphony-app`).

> **Working in the UI:** Treat this document as a reference for matching existing patterns — not a prompt to restyle untouched views. Reuse existing shared primitives in `src/components/ui/` and state hooks in `src/hooks/` rather than duplicating markup or state logic.

---

## 1. Design Philosophy & Aesthetic Direction

Symphony follows a **"Quiet Studio"** aesthetic — a unified fusion of **Full-Bleed Studio chrome** (collapsible, resizable navigation rails + compact `h-12` studio top bar) and **Quiet Card Stack** content panes (`max-w-3xl` hairline-bordered `rounded-2xl` cards) tailored for local-first AI orchestration and peer-to-peer compute mesh management:

- **Dark-first, neutral chrome**: Built on Tailwind CSS v4's `zinc` neutral scale so technical telemetry, code, and conversation content remain primary, accented sparingly with `violet` for brand identity and interactive focus.
- **Border-defined hierarchy**: Depth is communicated through `1px` hairline borders (`border-zinc-800`) and subtle surface opacity steps (`bg-zinc-950` vs. `bg-zinc-900/50`) rather than heavy drop shadows. Shadows are reserved for floating surfaces (composer, popovers, drawers, sheets).
- **Information-dense, scannable telemetry**: High-signal status dots, compact `11px–12px` labels, monospace technical values, and progressive disclosure (collapsible detail drawers for hardware, certificates, sensors, and tool calls) keep views calm by default while preserving engineering depth.
- **Cross-platform adaptive**: Designed in a single React + Tauri v2 frontend targeting desktop (`1240×820` default window, `380×600` minimum) and mobile/Android (safe-area insets, unified single-row top bar, slide-over navigation & threads drawers, and bottom sheets).

---

## 2. Color System & Theming

Symphony supports three theme preferences (`dark`, `light`, `auto`), defaulting to `dark` (`apps/symphony-app/src/theme.ts`, persisted under `localStorage["symphony.theme"]`), seven curated accent color presets (`nightshade`, `mono`, `slate`, `steel`, `moss`, `sand`, `plum`), defaulting to `nightshade` (persisted under `localStorage["symphony.accent"]`), and four orthogonal accessibility color palettes (`default`, `rg-safe`, `by-safe`, `mono`), defaulting to `default` (persisted under `localStorage["symphony.palette"]`). A pre-hydration inline script in `apps/symphony-app/index.html` applies `.dark`/`.light`, `data-accent`, and `data-palette` to `<html>` before first paint to prevent flash of unstyled content.

### Theme Token Architecture

- **Author using dark-mode Tailwind v4 tokens only — never add `dark:` prefixes or hardcoded hex colors in components.** Symphony remaps the underlying `--color-zinc-*`, `--color-violet-*`, `--color-emerald-*`, `--color-amber-*`, and `--color-rose-*` CSS custom properties under `html:not(.dark)`, `[data-accent="..."]`, and `[data-palette="..."]` in `apps/symphony-app/src/index.css`.
- **Curated Accent Color Presets (`data-accent`):** Orthogonal to Dark/Light mode, `mono`, `steel`, `slate`, `sand`, `plum`, and `moss` remap `--color-violet-*` while preserving semantic status colors (`emerald`/`amber`/`rose`). `.accent-preview[data-accent="..."]` renders accurate swatch dots in Settings. When `data-palette="mono"` (Achromatopsia) is active, it takes precedence over `data-accent`.
- **Colorblind-Safe Semantic Palettes (`data-palette`):** Orthogonal to Dark/Light mode, `rg-safe` (Protanopia/Deuteranopia: Sky/Gold/Vermilion), `by-safe` (Tritanopia: Teal/Coral/Crimson), and `mono` (Achromatopsia: luminance-stepped neutral) override semantic tokens in both dark and light modes. `.palette-preview[data-palette="..."]` lets Settings swatch dots preview each preset without hardcoded colors.
- **Custom Nightshade Brand Palette (`@theme` in `index.css`):** Symphony overrides Tailwind's default `--color-violet-50` through `--color-violet-950` tokens with a custom OKLCH deep violet-plum midpoint (`hue ~300.5°–301.5°`). Use standard `violet-*` utilities rather than raw hex/oklch values.

#### Neutral Surface & Ink Scale (`zinc`)

| Token | Role | Dark Mode (Default) | Light Mode (`html:not(.dark)`) |
| --- | --- | --- | --- |
| `zinc-950` | App canvas, recessed wells, code blocks | Tailwind `zinc-950` (`#09090b`) | `#bdbdc5` |
| `zinc-900` | Primary cards, sidebar chrome, popovers, drawers | Tailwind `zinc-900` (`#18181b`) | `#cbcbd2` |
| `zinc-800` | Hairline borders, dividers, secondary buttons, neutral chips | Tailwind `zinc-800` (`#27272a`) | `#adadb7` |
| `zinc-700` | Input borders, hover borders, elevated separators | Tailwind `zinc-700` (`#3f3f46`) | `#9696a2` |
| `zinc-600` | Subtle delimiters, inactive radio rings | Tailwind `zinc-600` (`#52525b`) | `#6e6e7a` |
| `zinc-500` | Muted metadata, timestamps, placeholders | Tailwind `zinc-500` (`#71717a`) | `#43434c` |
| `zinc-400` | Secondary body copy, subtitles, inactive icons | Tailwind `zinc-400` (`#a1a1aa`) | `#32323a` |
| `zinc-300` | Secondary interactive labels, table cells | Tailwind `zinc-300` (`#d4d4d8`) | `#2a2a32` |
| `zinc-200` | Emphasized labels, active neutral text | Tailwind `zinc-200` (`#e4e4e7`) | `#1d1d22` |
| `zinc-100` | Primary body & heading ink | Tailwind `zinc-100` (`#f4f4f5`) | `#111115` |
| `zinc-50` | High-emphasis headings, bold markdown, PIN display | Tailwind `zinc-50` (`#fafafa`) | `#09090b` |

#### Brand & Semantic Accent Palettes

Only four chromatic palettes are used across the entire app:

| Palette | Semantic Role | Solid Fill (Buttons / Dots) | Tinted Surface & Text (Light-mode remapped) |
| --- | --- | --- | --- |
| **Violet** | Primary brand, active nav/selection, links, focus, remote compute serving, Plan mode | `bg-violet-600 hover:bg-violet-500 text-white` | `bg-violet-500/15`, `border-violet-400/35` or `border-violet-500/50`, `text-violet-300`/`text-violet-200`/`text-violet-100` |
| **Emerald** | Online, ready, warm model, active local compute, LAN peer pull, fast hardware fit, read-only tools, Agent mode | `bg-emerald-600` / `bg-emerald-500` / `bg-emerald-400` | `bg-emerald-500/15`, `border-emerald-400/35`, `text-emerald-300`/`text-emerald-200` |
| **Amber** | Warning, loading/starting, balanced fit, thermal pacing, read/write tools, review status, missing binary | `bg-amber-400` | `bg-amber-500/15`, `border-amber-400/35`, `text-amber-300`/`text-amber-200` |
| **Rose** | Destructive actions, errors, stop/yield generation, failed tool calls, too-large models, expired pairing | `bg-rose-600 hover:bg-rose-500 text-white` | `bg-rose-500/15`, `border-rose-400/35` or `border-rose-500/30`, `text-rose-300`/`text-rose-200` |

> **Selection highlight**: Global text selection uses `selection:bg-violet-500/30` (`index.html`).

---

## 3. Typography

Symphony uses Tailwind v4's native system sans-serif and monospace font stacks with `antialiased` rendering on `<body>`. No external web fonts are bundled, keeping startup instant and offline-first.

### Type Scale

| Level | Classes | Usage |
| --- | --- | --- |
| Page Title | `text-base md:text-lg font-semibold tracking-tight` | Hero status headlines, top-level card stack titles |
| Hero / Pairing Display | `text-base md:text-lg font-semibold tracking-tight` (`text-2xl font-mono font-bold tracking-widest` for 6-digit PIN) | Hero status headlines, 6-digit pairing PIN |
| Section / Card Heading | `text-sm font-semibold` (or `text-xs font-semibold` in compact card headers) | Card titles, drawer headers, loaded model name |
| Conversational Body | `text-sm leading-relaxed` | User chat bubbles, assistant `MarkdownContent` prose, composer textarea |
| UI Body & Controls | `text-xs` (`0.75rem`) | Primary UI scale: buttons, form inputs, list rows, descriptions, banners, nav items (`text-sm` on desktop sidebar) |
| Metadata & Subtitles | `text-[0.6875rem]` (`11px` at 100%) | Card subtitles, timestamps, token counts, mono telemetry, status pills, uppercase section eyebrows (`uppercase tracking-wider`). Always author in `rem` so `TextScalePreference` (`87.5%–125%`) scales uniformly. |
| Micro Badges | `text-[0.625rem]` / `text-[0.5625rem]` | Quantization chips, scope tags (`custom`/`global`), capability pills, collapsed/mobile nav badges (authored in `rem`) |

### Monospace (`font-mono`) Convention

`font-mono` is systematically applied to machine-readable or quantitative data:
- Network addresses, ports, mDNS service names (`_symphony._tcp.local`), and endpoints
- Model identifiers, quantization tags (`Q4_K_M`), parameter counts, context lengths, and file sizes
- SHA-256 digests and certificate fingerprints
- Live telemetry (`tok/s`, latency `ms`, temperatures, memory ratios, countdowns, and numeric steppers with `tabular-nums`)
- Code blocks, inline code, tool names, and `SKILL.md` slugs

---

## 4. Layout, Spacing & Responsive Architecture

### Application Shell (`apps/symphony-app/src/App.tsx`)

- **Desktop (`md:` ≥ 768px)**:
  - Horizontal flex shell with a persistent collapsible left `<aside>` (`md:w-68 p-4` expanded, `md:w-16 p-2.5` collapsed, animated via `transition-[width] duration-200`, persisted in `localStorage["symphony.sidebarCollapsed"]`).
  - Contains the Symphony brand lockup, a flat 7-item primary navigation list (`Orchestrate`, `Automate`, `Intelligence`, `Models`, `Mesh`, `Permissions`, `Settings` — **Calm Tinted Rail**: active item uses a `3px` left `bg-violet-500` accent bar + `bg-violet-500/15 text-violet-200` tint with no divider between items), and the bottom live Engine/Mesh/LLM status widget. `ErrorLogView` and `LicensesView` render directly inside the `Settings` Quiet Studio detail pane.
  - Main content pane uses a unified **Rail-Backed Quiet Studio** frame across all 7 top-level views: a compact `h-12 px-4 border-b border-zinc-800/70 bg-zinc-950` desktop top bar above a collapsible, resizable left rail + independently scrolling detail pane (`Orchestrate`, `Automate`, `Intelligence`, `Models`, `Mesh`, `Permissions`, `Settings`).
- **Mobile (`< md`)**:
  - Full-screen root menu landing view mirroring the exact desktop 7-item order (`Orchestrate`, `Automate`, `Intelligence`, `Models`, `Mesh`, `Permissions`, `Settings`, `min-h-11` rows) plus the pinned Share Compute selector and live Engine/Mesh/LLM/Compute status card (with a full-height 1:1 right-aligned stop-square button while serving peers).
  - Unified single-row sticky top headers (`safe-top`, `bg-zinc-950/95 backdrop-blur`) with a native borderless circular `h-11 w-11 -ml-1.5 rounded-full` (`44×44px`) left `<ArrowLeft className="h-5 w-5" />` back button (showing a pulsing violet activity dot on top-level views when serving, downloading, or running automations), the current view or thread title + status subtitle, and contextual right actions.
  - Full-height content with **no bottom tab bar** (`safe-bottom` + `safe-x` + Android IME inset avoidance via `.ime-bottom` applied to the shell and scrollable view containers). Android hardware/gesture Back is handled via `useAndroidBackHandler` (and exits cleanly when on the root menu).

### Quiet Studio Layout Architecture

Every top-level view in Symphony (`Orchestrate`, `Automate`, `Intelligence`, `Models`, `Mesh`, `Permissions`, `Settings`) shares the unified **Rail-Backed Quiet Studio** frame:

- **Desktop (`lg+`):** Viewport-locked edge-to-edge split layout:
  - Collapsible, pointer- & keyboard-resizable left rail (`bg-zinc-900/35`, standardized `default 264px / min 200px / max 480px`, `16px` keyboard step, `Home`/`0` & double-click reset to default, `role="separator"` handle) starting directly with search/filters or grouped section rows (no duplicate section title band). All sidebar and studio rail widths/open states can be restored to defaults from **Settings → Appearance → Workspace Panel Layout**.
  - Compact `h-12 px-4 border-b border-zinc-800/70 bg-zinc-950` studio top bar inside the detail pane only (rail toggle, breadcrumbs, and passive `StatusPill` — **no actionable buttons** in the top bar; create actions live in the rail footer and edit/save/delete actions live inline in the detail hero).
  - Independently scrolling detail pane (`px-4 sm:px-6 py-5 safe-bottom`) housing a centered `max-w-3xl mx-auto` **Quiet Card Stack** (or conversational thread + optional split `CanvasFocusPane` in `Orchestrate`).
- **Mobile (`< lg`):** Full-screen rail/list view drilling into a detail view with a back arrow header (`ArrowLeft`), and slide-over drawers / `rounded-t-3xl` mobile bottom sheets (`role="dialog"`, `aria-modal="true"`) for create/edit/pairing forms.
- Supporting sub-components live under `src/components/orchestrate/`, `src/components/automate/`, `src/components/memory/`, and `src/components/models/`.

### Custom Utility Classes (`apps/symphony-app/src/index.css`)

- `.safe-top` / `.safe-bottom` / `.safe-left` / `.safe-right` / `.safe-x`: Combine `env(safe-area-inset-*)` with Android `WindowInsetsCompat`-bridged `--android-inset-*` CSS variables.
- `.ime-bottom`: Applies `--android-ime-bottom` so the root shell shrinks cleanly above the Android soft keyboard (`adjustResize`).
- `.touch-target`: Expands an element’s hit box to at least `44×44px` via an invisible centered `::after` pseudo-element, keeping compact visual controls (like `Switch` and inline icon buttons) touch-friendly across platforms.
- `.no-scrollbar`: Hides scrollbars on horizontal chip rails across WebKit, Firefox, and Edge.

---

## 5. Elevation, Borders & Corner Radii

### Corner Radius Scale

| Radius | Usage |
| --- | --- |
| `rounded-t-3xl` | Mobile bottom sheets (`OrchestrateView` runtime sheet) |
| `rounded-2xl` | Top-level cards, hero panels, grouped card stacks, chat message bubbles (`rounded-br-md` on user bubble), composer container, desktop split container, mobile top-rounded drawers |
| `rounded-xl` | Nested sub-cards, collapsible health/runtime bars, radio selection cards, `ToolCallsPanel`, code blocks, icon lockup boxes (`h-8 w-8` / `h-9 w-9`) |
| `rounded-lg` | Form inputs/selects/textareas, sidebar nav items, stat tiles, popover menu items, full-width tappable rows (`CopyableField`) |
| `rounded-md` | Compact metadata tags (`LAN Cached`, `Root CA`, role tags, inline code), nav count badges |
| `rounded-full` | Standalone action buttons, circular icon buttons (back arrows, dismiss/close `<X>`, composer actions), `SegmentedControl` tracks & active tabs, status pills, filter chips, toggle switch tracks/thumbs, progress bars, status indicator dots |

### Shadows

- Default cards and containers have **no shadow**.
- `shadow-sm`: User chat bubbles and active segmented buttons.
- `shadow-lg shadow-black/25`: Desktop floating chat composer.
- `shadow-2xl`: Popovers, slide-over drawers, and bottom sheets.

---

## 6. Component Patterns

### Shared UI Primitives (`apps/symphony-app/src/components/ui/`)

Core recurring patterns are centralized under `src/components/ui/`:
- **`Toast.tsx`**: Cross-platform floating notification system (`ToastProvider` + `useToast`) for transient feedback (`success`, `info`, `warning`, `error`). Anchored top-right on desktop (`md+`, `w-[360px]`) and top-center below the sticky header & safe-area on mobile (`< md`), stacking up to 3 elevated `bg-zinc-900/95 backdrop-blur-md` cards with a `3px` left semantic rail, tinted icon well, 4s hover-pausable auto-dismiss for `success`/`info`, sticky persistence for `warning`/`error`, and touch swipe-up dismiss on mobile.
- **`Banner.tsx`**: Inline contextual state banners (`error`, `success`, `warning`; `bg-{color}-500/10 border-{color}-500/35`) reserved for persistent or scoped state (e.g. thread chat errors, supervisor `last_error`, `ErrorLogView` fetch errors, modal form errors).
- **`Badge.tsx`**: Semantic badge split between `StatusPill` (`rounded-full`, live/semantic state with optional pulsing status dot) and `MetaTag` (`rounded-md`, static attributes like quantization, platform, scope, or `Root CA`), plus `FitBadgePill`.
- **`CopyableField.tsx`**: Standardized key-value copy rows (`CopyableField`) and action buttons (`CopyButton`) using `<Check>` (`text-emerald-400`) confirmation feedback.
- **`InlineConfirm.tsx`**: Two-step inline destructive confirmation (`bar` or `inline` variants) used across `ModelsView`, `NetworkView`, and `SkillsView` (with compact inline confirmations in `OrchestrateView` for deleting chats and projects).
- **`SegmentedControl.tsx`**: Unified **Tinted Violet Pill** segmented control (`rounded-xl border-zinc-800 bg-zinc-950` track; active `bg-violet-500/25 text-violet-200 border-violet-400/35 font-semibold`), supporting `md` and `sm` sizes, icons, count badges, `fullWidth` (for narrow studio rails), and `fullWidthMobile` responsive grids.
- **`Switch.tsx`**: Unified accessible toggle switch (`role="switch"`, `size="md"` `h-5 w-9` or `size="sm"` `h-4.5 w-8`, `bg-violet-500 border-violet-400` checked / `bg-zinc-800 border-zinc-700` unchecked) used across both studios and card stacks (`Models`, `Sharing`, `Automate`, `Intelligence`).

### Grouped Quiet Cards
Used across `Models`, `Network`, and `Sharing` to group related rows under a single calm border:
```tsx
<div className="rounded-2xl border border-zinc-800 bg-zinc-900/50 divide-y divide-zinc-800/80 overflow-hidden">
  {/* Header row: px-4 py-3 */}
  {/* Entity rows: p-4 */}
</div>
```

### Hero Status Cards
Top card of `Models`, `Network`, and `Sharing`:
- Eyebrow metadata row (`text-xs text-zinc-400` with `·` separators and optional `Root CA` or warning chip)
- Headline (`text-base md:text-lg font-semibold tracking-tight text-zinc-100`)
- Supporting telemetry line (`text-xs text-zinc-400`)
- Top-right status pill (`rounded-full border text-[11px] font-mono font-medium`) paired with one primary contextual action (`Unload`, `Refresh`, `Stop Task`)
- Optional bottom collapsible inspect bar (`rounded-xl border border-zinc-800/90 bg-zinc-950/60`)

### Buttons

| Variant | Classes |
| --- | --- |
| **Primary** | `bg-violet-600 hover:bg-violet-500 disabled:opacity-50 text-white text-xs font-medium min-h-10 px-4 py-2 rounded-full transition` |
| **Secondary (Filled)** | `bg-zinc-800 hover:bg-zinc-700 disabled:opacity-50 text-zinc-100 text-xs font-medium min-h-10 px-4 py-2 rounded-full transition` |
| **Secondary (Outlined)** | `border border-zinc-800 bg-zinc-950/70 hover:bg-zinc-800 text-zinc-300 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition` |
| **Destructive (Solid)** | `bg-rose-600 hover:bg-rose-500 disabled:opacity-50 text-white text-xs font-medium min-h-10 px-4 py-2 rounded-full transition` |
| **Destructive (Tinted)** | `border border-rose-500/30 bg-rose-500/15 hover:bg-rose-500/25 text-rose-200 text-xs font-medium min-h-10 px-3.5 py-2 rounded-full transition` |
| **Ghost / Subtle** | `text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70 text-xs px-3 py-1.5 rounded-full transition` |

### Inline Destructive Confirmation
Symphony avoids modal `window.confirm()` dialogs for destructive actions in `Models`, `Network`, and `SkillsView`, instead toggling an inline confirmation state (`Confirm Delete` / `Confirm Revoke` / `Confirm` + `Cancel`) directly in context.

### Form & Selection Controls
- **Text / URL Inputs, Selects & Textareas**: `rounded-lg bg-zinc-950` (or `bg-zinc-900` inside `bg-zinc-950` inset wells) with `border-zinc-700`, `px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500`, and uniform violet focus rings (`focus:outline-none focus:border-violet-500 focus:ring-1 focus:ring-violet-500/30`).
- **Toggle Switch (`Switch` in `src/components/ui/Switch.tsx`)**: `role="switch"`, `h-5 w-9` (`md`) or `h-4.5 w-8` (`sm`), `bg-violet-500 border-violet-400` when checked, `bg-zinc-800 border-zinc-700` when unchecked, white rounded-full thumb.
- **Numeric Stepper (`Stepper` in `SharingView`)**: `rounded-xl border-zinc-800 bg-zinc-950` housing `−` / `tabular-nums` mono value / `+` controls.
- **Segmented Controls (`SegmentedControl`)**: Recessed track (`rounded-xl border border-zinc-800 bg-zinc-950 p-1 gap-1`) with **Tinted Violet Pill** active state (`bg-violet-500/25 text-violet-200 border-violet-400/35 font-semibold`) across `SkillsView`, `ModelsView`, `SharingView`, and `OrchestrateView`.
- **Radio Cards**: Grid of `role="radio"` buttons (`SettingsView` theme selector, `SharingView` On/Idle/Off selector, `NetworkView` pairing actions) with top-right indicator dot.

### Overlays, Popovers & Sheets
- **Desktop Popovers (`OrchestrateView`)**: Positioned `absolute bottom-full mb-2 w-72 rounded-xl border border-zinc-700/90 bg-zinc-900 shadow-2xl p-1.5 z-30`; closed on outside click or `Escape`.
- **Responsive Drawer / Bottom Sheet (`ModelsView`, `SkillsView`, `AutomateView`, `MeshView`, `PermissionsView`, `OrchestrateView`)**: Full-screen backdrop `fixed inset-0 z-50 bg-black/60 backdrop-blur-[2px]` with `role="dialog"`, `aria-modal="true"`, and `aria-label`/`aria-labelledby`; `bg-zinc-900` surface, mobile bottom sheets with `rounded-t-3xl`, `max-h-[85dvh]` / `max-h-[88dvh]`, centered `w-10 h-1` grab handle, and bordered square `<X>` close button (`h-8 w-8 rounded-lg border-zinc-800 bg-zinc-950/70`). Desktop drawers dock right (`md:max-w-md` / `md:max-w-lg`, `md:rounded-none`); mobile project drawer docks left (`w-[84%] max-w-[320px]`). Avoid centered modal dialogs for create/edit forms.

### Conversational & Agentic Components
- **User Message (Quiet Editorial)**: Right-aligned `max-w-[85%] rounded-2xl rounded-br-md border border-violet-400/35 bg-violet-500/15 text-zinc-100 px-4 py-2.5 text-sm`, paired with `PersistedAttachmentChip` cards (`border-zinc-800 bg-zinc-900/85`).
- **Assistant Message**: Borderless editorial stream (`max-w-3xl`) with subtle eyebrow metadata (`sender · time`), quiet hover/footer **Copy** action, and `MarkdownContent` supporting GFM tables, GitHub-style alert callouts (`> [!NOTE]` / `[!TIP]` / `[!WARNING]` / `[!CAUTION]` / `[!IMPORTANT]`), and modular custom fenced code blocks (`src/components/markdown/`):
  - `diff` / `patch` (`DiffCodeBlock`: `+`/`-`/`@@` highlighting, `+N / -M` pills, toggleable line numbers)
  - Standard code blocks (`EnhancedCodeBlock`: `path=`/`title=` header pill, lightweight offline syntax tinting, auto-collapse >30 lines)
  - `html` / `htm` / `svg` / `html-preview` (`HtmlPreviewFrame`: auto-previews `html-preview`, `svg`, and full HTML documents; defaults short `html` snippets to **Code** with opt-in **Preview**)
  - `mermaid` (`MermaidBlock`: lazy offline theme-synced SVG diagrams with `Diagram`/`Code` toggle and `CanvasFocusPane` expand)
  - `csv` / `tsv` (`CsvTableBlock`: `Table`/`Raw` toggle with column sorting)
  - `json` (`JsonTreeBlock`: collapsible `Tree`/`Raw` inspector)
  - `math` / `latex` / `tex` (`MathBlock`: lazy offline KaTeX display rendering with `Rendered`/`TeX` toggle)
- **Thinking & Tool Execution (`ThinkingBlock`, `ToolCallsPanel`, `ActivityPanel`)**: Inline collapsible pills (`border-zinc-800/90 bg-zinc-900/55`, switching to violet while running/streaming or amber on failure/approval pause) that expand into inset `rounded-xl border-zinc-800/80 bg-zinc-950/65` detail panels with expandable tool arguments/output.
  - **Strict Chronological Execution Invariant (NO EXCEPTIONS):** Every tool invocation, subagent run, and execution artifact in `OrchestrateView` MUST be rendered strictly chronologically at the exact point in the turn where it was invoked (interleaved via `orchestrateTimeline.ts` inside `ActivityPanel` — never pinned to the bottom of a turn/chat or rendered below final assistant prose). Nested `subagent` rows keep their active (`running` / `paused_approval`) rows directly visible beneath the collapsed `ActivityPanel` pill while executing (with live turns, expandable trace, and inline `Cancel`), and tuck back into the collapsed chronological pill once finished.
- **Quiet Capsule Composer & Queued Prompts Rail**: Floating `rounded-[22px]` borderless-interior capsule (`bg-zinc-900/90 border-zinc-800/90`) with pill mode/runtime chips, a dedicated `Brain` Thinking toggle/popover (automatically hidden when the active model has no thinking or only a single non-auto option), circular `h-10 w-10` `Paperclip` / `ArrowUp` (or `Square` stop) buttons, and a docked queued-prompts rail (`rounded-t-xl border-b-0 bg-zinc-950/85`) anchored directly above the capsule. On desktop, pressing `Enter` sends (and `Shift+Enter` inserts a newline); on mobile, `Enter` inserts a newline and sending uses the Send button (while `Enter` still selects an open slash command).
- **HTML & Diagram Preview (`CanvasFocusPane` + `HtmlPreviewFrame`)**: Interactive split pane in `OrchestrateView` with `Preview`/`Code` toggle, desktop/mobile viewport switch, reload/copy controls, and sandboxed iframe rendering.

---

## 7. Iconography & Motion

- **Icon Set**: Exclusively `lucide-react` (stroke icons).
  - `h-3 w-3` (`12px`): Inline badges, micro indicators, copy icons inside rows.
  - `h-3.5 w-3.5` (`14px`): Standard button icons, chevrons, form actions.
  - `h-4 w-4` (`16px`): Navigation icons, card header icons, drawer close buttons, empty-state icons inside `h-8`/`h-9` boxes.
  - `h-5 w-5` (`20px`): Large empty-state icons (`h-11 w-11` container). Brand mark uses `<SymphonyMark />` (`src/components/ui/SymphonyMark.tsx`, 5-bar pointy-top hexagon with cut-thru single sine wave).
- **Motion**:
  - `transition` on interactive hover/color/border states.
  - `transition-[width] duration-200` on desktop sidebar collapse.
  - `transition-all duration-300` on download progress bars.
  - `animate-spin` on `Loader2` and active `RefreshCw` icons.
  - `animate-pulse` on live status dots (active compute, streaming, remote serving, active downloads, LAN discovery).

---

## 8. Accessibility & Interaction Baseline

- All interactive controls target **`≥40–44px`** hit areas (directly via `h-10`/`h-11`/`min-h-11` or via `.touch-target` on compact visual controls such as `Switch`, dismiss `<X>`, and inline icon actions) with **`≥8px`** (`gap-2`) separation between adjacent destructive or primary actions.
- Hover-only affordances (e.g., message footer Copy actions) must gate on `@media (hover: hover)` rather than viewport-width breakpoints (`sm:`) so touch tablets, foldables, and landscape phones retain full access.
- Mobile bottom sheets (`rounded-t-3xl`) support touch swipe-down dismissal on the grab handle in addition to backdrop tap, `Escape`, and Android Back.
- Global WebView ergonomics (`index.css`): `overscroll-behavior: none`, `-webkit-tap-highlight-color: transparent`, `touch-action: manipulation` on interactive controls, subtle `:active` press feedback, and Android status/navigation bar icon contrast synced to Symphony’s resolved Dark/Light theme via `__SYMPHONY_ANDROID_UI__`.
- All non-submit buttons explicitly set `type="button"`.
- Icon-only buttons and custom switches provide `aria-label` (and `title` for desktop hover tooltips).
- Global keyboard focus-visible rings (`outline: 2px solid color-mix(in oklab, var(--color-violet-500) 75%, transparent)`) are defined in `apps/symphony-app/src/index.css` for all buttons, links, switches, radio cards, and tabs.
- Radio groups, tabs, and switches use semantic `role="radiogroup"`, `role="radio"`, `role="tablist"`, `role="tab"`, `role="switch"`, and `aria-checked`/`aria-selected`.
- Overlays (popovers, mobile drawers, sheets) support `Escape` key and backdrop-click dismissal.
