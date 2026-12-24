/**
 * Hexagonify runtime geometry controller.
 *
 * When enabled (`html[data-hexagonify="true"]`), observes `.rounded-full`
 * elements and computes crisp 120-degree hexagonal `clip-path` polygons:
 * - Horizontal (wide, `w > h * 1.15`): flat top/bottom, pointy left/right.
 * - Circular (`w ≈ h`) and vertical (tall, `h > w`): pointy top/bottom, flat left/right.
 *
 * For bordered elements, computes a padding-box `polygon(evenodd, ...)` mask
 * for `::before` (which uses `border-color: inherit` to stay live-synced with
 * hover, theme, accent, and colorblind palette changes without overlapping
 * native top/bottom/left/right border pixels).
 *
 * Completely idle with zero observers when Hexagonify is disabled.
 */

type Point = [number, number];

const HEX_SELECTOR = ".rounded-full, .hex-badge, .rounded-2xl, .rounded-xl";

type ShapeKind = "hex" | "oct-lg" | "oct-md";

function getShapeKind(el: HTMLElement): ShapeKind | null {
  if (
    el.classList.contains("rounded-full") ||
    el.classList.contains("hex-badge")
  ) {
    return "hex";
  }
  if (el.classList.contains("rounded-2xl")) {
    return "oct-lg";
  }
  if (el.classList.contains("rounded-xl")) {
    return "oct-md";
  }
  return null;
}
const HEX_PROPS = [
  "--hex-clip",
  "--hex-border-clip",
  "--hex-fill-t",
  "--hex-fill-r",
  "--hex-fill-b",
  "--hex-fill-l",
  "--hex-input-bg",
] as const;

let active = false;
let mutationObserver: MutationObserver | null = null;
let resizeObserver: ResizeObserver | null = null;
const tracked = new Set<HTMLElement>();
const pending = new Set<HTMLElement>();
let rafId: number | null = null;

function formatPoints(pts: Point[]): string {
  return pts.map(([x, y]) => `${x.toFixed(2)}px ${y.toFixed(2)}px`).join(", ");
}

function shiftPoints(pts: Point[], dx: number, dy: number): Point[] {
  return pts.map(([x, y]) => [x + dx, y + dy]);
}

function buildHexPolygons(
  w: number,
  h: number,
  t: number,
  forceHorizontal = false,
): { outer: Point[]; inner: Point[] } {
  const isHorizontal = forceHorizontal || w > h * 1.15;

  if (isHorizontal) {
    // True 120-degree end bevel: h / (2 * sqrt(3)) ~= 0.288675 * h
    const d = Math.min(h * 0.288675, w * 0.35);
    const halfH = h / 2;
    const outer: Point[] = [
      [0, halfH],
      [d, 0],
      [w - d, 0],
      [w, halfH],
      [w - d, h],
      [d, h],
    ];

    const edgeLen = Math.hypot(d, halfH);
    const xTip = halfH > 0 ? Math.min(w / 2, (t * edgeLen) / halfH) : t;
    const xTop =
      halfH > 0
        ? Math.min(w / 2, d + (t * (edgeLen - d)) / halfH)
        : d + t;
    const yTop = Math.min(halfH, t);

    const inner: Point[] = [
      [xTip, halfH],
      [xTop, yTop],
      [w - xTop, yTop],
      [w - xTip, halfH],
      [w - xTop, h - yTop],
      [xTop, h - yTop],
    ];

    return { outer, inner };
  }

  // Circular (near-square) or vertical (tall): pointy top/bottom, flat left/right
  const isCircle = Math.abs(w - h) <= Math.max(w, h) * 0.15;
  const hexW = isCircle ? Math.min(w, h * 0.866025) : w;
  const x0 = Math.max(0, (w - hexW) / 2);
  const x1 = w - x0;
  const effW = x1 - x0;
  const halfW = effW / 2;
  const d = isCircle ? h * 0.25 : Math.min(effW * 0.288675, h * 0.35);

  const outer: Point[] = [
    [w / 2, 0],
    [x1, d],
    [x1, h - d],
    [w / 2, h],
    [x0, h - d],
    [x0, d],
  ];

  const edgeLen = Math.hypot(halfW, d);
  const yTip = halfW > 0 ? Math.min(h / 2, (t * edgeLen) / halfW) : t;
  const ySide =
    halfW > 0
      ? Math.min(h / 2, d + (t * (edgeLen - d)) / halfW)
      : d + t;
  const xInL = Math.min(w / 2, x0 + t);
  const xInR = Math.max(w / 2, x1 - t);

  const inner: Point[] = [
    [w / 2, yTip],
    [xInR, ySide],
    [xInR, h - ySide],
    [w / 2, h - yTip],
    [xInL, h - ySide],
    [xInL, ySide],
  ];

  return { outer, inner };
}

function buildOctagonPolygons(
  w: number,
  h: number,
  t: number,
  chamferPx: number,
): { outer: Point[]; inner: Point[] } {
  const c = Math.min(chamferPx, w * 0.25, h * 0.25);
  const outer: Point[] = [
    [c, 0],
    [w - c, 0],
    [w, c],
    [w, h - c],
    [w - c, h],
    [c, h],
    [0, h - c],
    [0, c],
  ];

  // Perpendicular inset of 45-degree chamfered edges by t:
  // intersection with orthogonal inner edges shifts along edge by t * (sqrt(2) - 1)
  const k = t * (Math.SQRT2 - 1);
  const ck = Math.min(c + k, w / 2, h / 2);
  const tx = Math.min(t, w / 2);
  const ty = Math.min(t, h / 2);

  const inner: Point[] = [
    [ck, ty],
    [w - ck, ty],
    [w - tx, ck],
    [w - tx, h - ck],
    [w - ck, h - ty],
    [ck, h - ty],
    [tx, h - ck],
    [tx, ck],
  ];

  return { outer, inner };
}

function buildInputBorderSvg(
  w: number,
  h: number,
  shape: ShapeKind,
  forceHorizontal: boolean,
  strokeWidth: number,
  strokeColor: string,
): string {
  // Inset stroke by half strokeWidth so it sits crisply inside the clip-path
  const { inner: mid } =
    shape === "hex"
      ? buildHexPolygons(w, h, strokeWidth * 0.5, forceHorizontal)
      : buildOctagonPolygons(
          w,
          h,
          strokeWidth * 0.5,
          shape === "oct-lg" ? 12 : 8,
        );
  const pointsAttr = mid
    .map(([x, y]) => `${x.toFixed(2)},${y.toFixed(2)}`)
    .join(" ");
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${w.toFixed(2)}" height="${h.toFixed(2)}" viewBox="0 0 ${w.toFixed(2)} ${h.toFixed(2)}"><polygon points="${pointsAttr}" fill="none" stroke="${strokeColor}" stroke-width="${strokeWidth}" vector-effect="non-scaling-stroke"/></svg>`;
  return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
}

function clearElement(el: HTMLElement): void {
  delete el.dataset.hexActive;
  delete el.dataset.hexBordered;
  delete el.dataset.hexPos;
  delete el.dataset.hexInput;
  for (const prop of HEX_PROPS) {
    el.style.removeProperty(prop);
  }
}

function updateElement(el: HTMLElement): void {
  const shape = el.isConnected ? getShapeKind(el) : null;
  if (!shape) {
    untrackElement(el);
    return;
  }

  const rect = el.getBoundingClientRect();
  const w = rect.width;
  const h = rect.height;
  if (w < 1 || h < 1) return;

  const cs = window.getComputedStyle(el);
  const bt = parseFloat(cs.borderTopWidth) || 0;
  const br = parseFloat(cs.borderRightWidth) || 0;
  const bb = parseFloat(cs.borderBottomWidth) || 0;
  const bl = parseFloat(cs.borderLeftWidth) || 0;
  const bw = Math.max(bt, br, bb, bl);

  const isScrollContainer =
    shape !== "hex" &&
    (cs.overflowX === "auto" ||
      cs.overflowX === "scroll" ||
      cs.overflowY === "auto" ||
      cs.overflowY === "scroll");

  const { outer, inner } =
    shape === "hex"
      ? buildHexPolygons(
          w,
          h,
          Math.max(bw, 1),
          el.classList.contains("hex-badge"),
        )
      : buildOctagonPolygons(
          w,
          h,
          Math.max(bw, 1),
          shape === "oct-lg" ? 12 : 8,
        );

  el.dataset.hexActive = "true";
  el.style.setProperty("--hex-clip", `polygon(${formatPoints(outer)})`);

  if (bw > 0 && !isScrollContainer) {
    if (el.tagName === "INPUT" || el.tagName === "TEXTAREA") {
      delete el.dataset.hexBordered;
      delete el.dataset.hexPos;
      el.dataset.hexInput = "true";
      const color = cs.borderTopColor || "currentColor";
      el.style.setProperty(
        "--hex-input-bg",
        buildInputBorderSvg(
          w,
          h,
          shape,
          el.classList.contains("hex-badge"),
          bw,
          color,
        ),
      );
    } else {
      delete el.dataset.hexInput;
      el.style.removeProperty("--hex-input-bg");
      if (cs.position === "static") {
        el.dataset.hexPos = "relative";
      }
      el.dataset.hexBordered = "true";

      const pw = Math.max(0, w - bl - br);
      const ph = Math.max(0, h - bt - bb);
      const outerShift = shiftPoints(outer, -bl, -bt);
      const innerShift = shiftPoints(inner, -bl, -bt);
      const outerLoop = [...outerShift, outerShift[0]];
      const innerLoop = [...innerShift, innerShift[0]];

      el.style.setProperty(
        "--hex-border-clip",
        `polygon(evenodd, ${formatPoints(outerLoop)}, ${formatPoints(innerLoop)})`,
      );
      el.style.setProperty("--hex-fill-l", `${Math.ceil(pw / 2)}px`);
      el.style.setProperty("--hex-fill-r", `${Math.floor(pw / 2)}px`);
      el.style.setProperty("--hex-fill-t", `${Math.ceil(ph / 2)}px`);
      el.style.setProperty("--hex-fill-b", `${Math.floor(ph / 2)}px`);
    }
  } else {
    delete el.dataset.hexBordered;
    delete el.dataset.hexPos;
    delete el.dataset.hexInput;
    el.style.removeProperty("--hex-border-clip");
    el.style.removeProperty("--hex-input-bg");
  }
}

function scheduleFlush(): void {
  if (rafId !== null) return;
  rafId = window.requestAnimationFrame(() => {
    rafId = null;
    if (!active) {
      pending.clear();
      return;
    }
    const batch = Array.from(pending);
    pending.clear();
    for (const el of batch) {
      updateElement(el);
    }
  });
}

function queueElement(el: HTMLElement): void {
  pending.add(el);
  scheduleFlush();
}

function trackElement(el: HTMLElement): void {
  if (tracked.has(el)) {
    queueElement(el);
    return;
  }
  tracked.add(el);
  resizeObserver?.observe(el);
  queueElement(el);
}

function untrackElement(el: HTMLElement): void {
  if (!tracked.has(el)) return;
  tracked.delete(el);
  pending.delete(el);
  resizeObserver?.unobserve(el);
  clearElement(el);
}

function scanSubtree(root: Node): void {
  if (!(root instanceof Element)) return;
  if (root instanceof HTMLElement && getShapeKind(root) !== null) {
    trackElement(root);
  }
  const matches = root.querySelectorAll(HEX_SELECTOR);
  for (let i = 0; i < matches.length; i++) {
    const node = matches[i];
    if (node instanceof HTMLElement) {
      trackElement(node);
    }
  }
}

function handleInputFocusChange(event: FocusEvent): void {
  const target = event.target;
  if (
    target instanceof HTMLElement &&
    target.dataset.hexInput === "true" &&
    tracked.has(target)
  ) {
    queueElement(target);
  }
}

export function refreshHexagonifyInputs(): void {
  if (!active) return;
  for (const el of tracked) {
    if (el.dataset.hexInput === "true") {
      queueElement(el);
    }
  }
}

export function startHexagonify(): void {
  if (active || typeof window === "undefined" || typeof document === "undefined") {
    return;
  }
  active = true;

  resizeObserver = new ResizeObserver((entries) => {
    for (const entry of entries) {
      if (entry.target instanceof HTMLElement) {
        queueElement(entry.target);
      }
    }
  });

  mutationObserver = new MutationObserver((mutations) => {
    for (const mutation of mutations) {
      if (mutation.type === "childList") {
        mutation.addedNodes.forEach((node) => scanSubtree(node));
        mutation.removedNodes.forEach((node) => {
          if (node instanceof HTMLElement && tracked.has(node)) {
            untrackElement(node);
          }
          if (node instanceof Element) {
            const removed = node.querySelectorAll("[data-hex-active]");
            for (let i = 0; i < removed.length; i++) {
              const el = removed[i];
              if (el instanceof HTMLElement) {
                untrackElement(el);
              }
            }
          }
        });
      } else if (
        mutation.type === "attributes" &&
        mutation.target instanceof HTMLElement
      ) {
        const el = mutation.target;
        if (getShapeKind(el) !== null) {
          trackElement(el);
        } else if (tracked.has(el)) {
          untrackElement(el);
        }
      }
    }
  });

  mutationObserver.observe(document.body, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ["class"],
  });

  document.addEventListener("focusin", handleInputFocusChange, true);
  document.addEventListener("focusout", handleInputFocusChange, true);

  scanSubtree(document.body);
}

export function stopHexagonify(): void {
  if (!active) return;
  active = false;

  if (rafId !== null) {
    window.cancelAnimationFrame(rafId);
    rafId = null;
  }
  mutationObserver?.disconnect();
  mutationObserver = null;
  resizeObserver?.disconnect();
  resizeObserver = null;

  document.removeEventListener("focusin", handleInputFocusChange, true);
  document.removeEventListener("focusout", handleInputFocusChange, true);

  pending.clear();
  for (const el of tracked) {
    clearElement(el);
  }
  tracked.clear();
}
