/*
 * The shelf's right-click wheel. Hold the right button and pull toward a wedge, then let go to
 * pick it (a marking menu); letting go back in the middle cancels. A quick right-click instead
 * leaves the wheel open, so a wedge can be clicked. Wedges never move, so a pull in the same
 * direction always picks the same thing; one that doesn't apply is shown dimmed.
 *
 * The wedge is chosen by the direction from the wheel's centre alone, however far the pointer
 * is pulled, so a long or fast pull still lands.
 */

export interface RadialItem {
  /** The full name, for screen readers. */
  label: string;
  /** What the wedge prints. */
  short: string;
  /** Inline SVG contents on a 24-unit grid, drawn with strokes. A constant, never user text. */
  icon: string;
  danger?: boolean;
  disabled?: boolean;
  run: () => void;
}

interface Hooks {
  onOpen?: () => void;
  onClose?: () => void;
}

const SVG_NS = "http://www.w3.org/2000/svg";
/** The dead zone's radius: pulling no further than this picks nothing. */
const INNER = 30;
const OUTER = 100;
/** Room around the ring for its shadow, and how close it may come to the window's edges. */
const MARGIN = 12;
/** A release within this long of the press, without pulling, leaves the wheel open. */
const TAP_MS = 300;
/** The gap between wedges, in degrees. */
const GAP = 2;
const ICON_SIZE = 20;

interface Wheel {
  root: HTMLElement;
  wedges: SVGGElement[];
  needle: SVGElement;
  items: RadialItem[];
  cx: number;
  cy: number;
  /** Where the right button went down; the wheel is shifted off it near the window's edges. */
  px: number;
  py: number;
  mode: "pull" | "sticky";
  openedAt: number;
  active: number | null;
  hooks: Hooks;
}

let wheel: Wheel | null = null;

export const radialOpen = () => wheel !== null;

/** A point `r` from the centre at `deg` degrees clockwise from straight up, in the SVG's units. */
function polar(r: number, deg: number): [number, number] {
  const a = (deg * Math.PI) / 180;
  return [OUTER + MARGIN + r * Math.sin(a), OUTER + MARGIN - r * Math.cos(a)];
}

/** An annular sector from `from` to `to` degrees. */
function sectorPath(from: number, to: number): string {
  const large = to - from > 180 ? 1 : 0;
  const [ox0, oy0] = polar(OUTER, from);
  const [ox1, oy1] = polar(OUTER, to);
  const [ix1, iy1] = polar(INNER, to);
  const [ix0, iy0] = polar(INNER, from);
  return (
    `M${ox0} ${oy0} A${OUTER} ${OUTER} 0 ${large} 1 ${ox1} ${oy1} ` +
    `L${ix1} ${iy1} A${INNER} ${INNER} 0 ${large} 0 ${ix0} ${iy0} Z`
  );
}

function svg<K extends keyof SVGElementTagNameMap>(tag: K, className: string, attrs: Record<string, string | number> = {}) {
  const node = document.createElementNS(SVG_NS, tag);
  node.setAttribute("class", className);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, String(value));
  return node;
}

function wedge(item: RadialItem, index: number, count: number): SVGGElement {
  const step = 360 / count;
  const mid = index * step;
  const g = svg("g", "radial-wedge", { role: "menuitem", "aria-label": item.label });
  if (item.danger) g.classList.add("danger");
  if (item.disabled) {
    g.classList.add("disabled");
    g.setAttribute("aria-disabled", "true");
  }
  g.append(svg("path", "radial-face", { d: sectorPath(mid - step / 2 + GAP / 2, mid + step / 2 - GAP / 2) }));
  const radius = (INNER + OUTER) / 2;
  const [x, y] = polar(radius, mid);
  const icon = svg("svg", "radial-icon", {
    x: x - ICON_SIZE / 2,
    y: y - ICON_SIZE / 2 - 7,
    width: ICON_SIZE,
    height: ICON_SIZE,
    viewBox: "0 0 24 24",
    "aria-hidden": "true",
  });
  icon.innerHTML = item.icon;
  const text = svg("text", "radial-label", { x, y: y + 15, "text-anchor": "middle", "aria-hidden": "true" });
  text.textContent = item.short;
  g.append(icon, text);
  return g;
}

/**
 * The pointer's offset from where it is measured: a pull from the press, so a wheel shifted to
 * fit the window doesn't start out pointing at a wedge; an open wheel from its drawn centre.
 */
function offset(w: Wheel, x: number, y: number): [number, number] {
  return w.mode === "pull" ? [x - w.px, y - w.py] : [x - w.cx, y - w.cy];
}

/** The wedge the pointer points at, or `null` in the dead zone, on a disabled wedge, or (open) off the ring. */
function wedgeAt(w: Wheel, x: number, y: number): number | null {
  const [dx, dy] = offset(w, x, y);
  const distance = Math.hypot(dx, dy);
  if (distance < INNER) return null;
  if (w.mode === "sticky" && distance > OUTER + 6) return null;
  const deg = ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
  const index = Math.round(deg / (360 / w.items.length)) % w.items.length;
  return w.items[index].disabled ? null : index;
}

function track(w: Wheel, x: number, y: number) {
  const index = wedgeAt(w, x, y);
  if (index !== w.active) {
    if (w.active !== null) w.wedges[w.active].classList.remove("active");
    if (index !== null) w.wedges[index].classList.add("active");
    w.active = index;
  }
  // The needle on the hub follows the pull once it leaves the dead zone.
  const [dx, dy] = offset(w, x, y);
  const pulled = Math.hypot(dx, dy) >= INNER;
  w.needle.classList.toggle("shown", pulled);
  if (pulled) {
    const deg = (Math.atan2(dx, -dy) * 180) / Math.PI;
    w.needle.setAttribute("transform", `rotate(${deg.toFixed(1)} ${OUTER + MARGIN} ${OUTER + MARGIN})`);
  }
}

function pick(w: Wheel, index: number) {
  const item = w.items[index];
  closeRadial();
  item.run();
}

export function closeRadial() {
  const w = wheel;
  if (!w) return;
  wheel = null;
  w.root.remove();
  document.removeEventListener("keydown", onKey, true);
  window.removeEventListener("blur", closeRadial);
  w.hooks.onClose?.();
}

function onKey(event: KeyboardEvent) {
  if (event.key === "Escape") closeRadial();
}

/** Opens the wheel at the pointer of `event`, a right-button press. */
export function openRadial(event: PointerEvent, items: RadialItem[], hooks: Hooks = {}) {
  closeRadial();
  const reach = OUTER + MARGIN;
  // Kept whole inside the window: the shelf sits in the screen's bottom-right corner.
  const cx = Math.min(Math.max(event.clientX, reach), window.innerWidth - reach);
  const cy = Math.min(Math.max(event.clientY, reach), window.innerHeight - reach);

  const root = document.createElement("div");
  root.className = "radial";
  root.setAttribute("role", "menu");
  root.setAttribute("aria-label", "Shelf actions");
  const ring = svg("svg", "radial-ring", { width: reach * 2, height: reach * 2, viewBox: `0 0 ${reach * 2} ${reach * 2}` });
  ring.style.left = `${cx - reach}px`;
  ring.style.top = `${cy - reach}px`;
  const wedges = items.map((item, i) => wedge(item, i, items.length));
  const hub = svg("circle", "radial-hub", { cx: reach, cy: reach, r: INNER - 6 });
  const needle = svg("path", "radial-needle", {
    d: `M${reach - 5} ${reach - INNER + 11} L${reach} ${reach - INNER + 4} L${reach + 5} ${reach - INNER + 11} Z`,
  });
  ring.append(...wedges, hub, needle);
  root.append(ring);
  document.body.append(root);

  const w: Wheel = { root, wedges, needle, items, cx, cy, px: event.clientX, py: event.clientY, mode: "pull", openedAt: event.timeStamp, active: null, hooks };
  wheel = w;
  track(w, event.clientX, event.clientY);
  root.setPointerCapture(event.pointerId);

  root.addEventListener("pointermove", (e) => track(w, e.clientX, e.clientY));
  root.addEventListener("pointerup", (e) => {
    if (w.mode !== "pull" || e.button !== 2) return;
    track(w, e.clientX, e.clientY);
    if (w.active !== null) return pick(w, w.active);
    const tapped = e.timeStamp - w.openedAt < TAP_MS && Math.hypot(e.clientX - w.px, e.clientY - w.py) < INNER;
    if (!tapped) return closeRadial();
    w.mode = "sticky";
    track(w, e.clientX, e.clientY);
  });
  root.addEventListener("pointerdown", (e) => {
    if (w.mode !== "sticky") return;
    e.preventDefault();
    track(w, e.clientX, e.clientY);
    if (w.active !== null) pick(w, w.active);
    else closeRadial();
  });
  // Losing the pointer mid-pull (another window took it) cancels; after the release it is expected.
  root.addEventListener("lostpointercapture", () => {
    if (w.mode === "pull" && wheel === w) closeRadial();
  });
  document.addEventListener("keydown", onKey, true);
  window.addEventListener("blur", closeRadial);
  hooks.onOpen?.();
}

/** Icons for the shelf's wheel, on a 24-unit grid. */
export const RADIAL_ICONS = {
  refresh: '<path d="M19.5 12a7.5 7.5 0 1 1-2.2-5.3"/><path d="M19.5 4.5v4.5H15"/>',
  trophies: '<path d="M12 3.8l2.5 5.1 5.6.8-4 3.9 1 5.6-5.1-2.7-5 2.7.9-5.6-4-3.9 5.6-.8z"/>',
  export: '<rect x="3.5" y="5" width="17" height="14" rx="2"/><circle cx="9" cy="10" r="1.6"/><path d="M20.5 16l-5-5-8.5 8"/>',
  settings: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>',
  quit: '<path d="M12 3.5v8"/><path d="M6.7 6.7a7.5 7.5 0 1 0 10.6 0"/>',
  remove: '<path d="M4.5 7h15M10 7V4.5h4V7M6.5 7l1 12.5h9l1-12.5"/>',
} as const;
