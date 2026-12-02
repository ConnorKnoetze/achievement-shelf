/*
 * Drawing achievements as graded slabs on rails, shared by the shelf and the exporter, and the
 * framed pictures of them that are exported (posted to Steam, saved, copied). Only the look is
 * here; the shelf adds hovering, dragging and the certificate on top. Styles are in shelf.css,
 * which every page that draws slabs loads.
 */
import { platinumLabel, rarityTier } from "./rarity";

export type Source =
  | "steam"
  | "gog"
  | "ubisoft"
  | "ea"
  | "retro"
  | "xbox"
  | "epic"
  | "psn"
  | "rpcs3"
  | "shadps4"
  | "xenia"
  | "bbport"
  | "rockstar";

export interface ShelfItem {
  source: Source;
  gameId: string;
  apiName: string;
  title: string;
  description: string;
  hidden: boolean;
  icon: string;
  unlockedAt: number;
  rarity: number | null;
  /** The achievement that completed its game. */
  platinum: boolean;
  gameName: string;
  iconUrl: string | null;
}

export interface TrophyKey {
  source: Source;
  gameId: string;
  apiName: string;
}

/** Matches `game_key` in src-tauri/src/achievement.rs. */
export const gameKeyOf = (item: TrophyKey) => `${item.source}:${item.gameId}`;
export const keyOf = (item: TrophyKey) => `${gameKeyOf(item)}:${item.apiName}`;

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text?: string) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** Drawn cup for achievements without an icon. */
const FALLBACK_ICON =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M7 4h10v5a5 5 0 0 1-10 0V4z"/><path d="M7 6H4.5a2.5 2.5 0 0 0 2.9 3.9M17 6h2.5a2.5 2.5 0 0 1-2.9 3.9"/>' +
  '<path d="M12 14v4M8.5 20h7"/></svg>';

/**
 * The printed grade: a tier block in the tier colour over the unlock percentage.
 * Achievements without a known rarity are "Ungraded".
 */
export function gradeLabel(item: ShelfItem, className: string): HTMLElement {
  const tier = rarityTier(item.rarity);
  const label = el("div", className);
  if (tier) label.classList.add(`tier-${tier}`);
  label.append(
    el("span", "grade-tier", tier ?? "Ungraded"),
    el("span", "grade-pct", item.rarity !== null && tier ? `${item.rarity.toFixed(1)}%` : "—"),
  );
  return label;
}

/** The achievement icon in a dark insert, or the drawn cup when it has none. */
export function iconInsert(item: ShelfItem, className: string, alt: string): HTMLElement {
  const insert = el("div", className);
  if (item.iconUrl) {
    const img = document.createElement("img");
    img.src = item.iconUrl;
    img.alt = alt;
    img.draggable = false;
    insert.append(img);
  } else {
    const fallback = el("div", "slab-fallback");
    fallback.innerHTML = FALLBACK_ICON;
    insert.append(fallback);
  }
  return insert;
}

/**
 * Each achievement is a `.slot` holding a `.slab`. The slot is the hit box and never moves;
 * hovering it lifts the slab inside (see `renderItem` in shelf.ts).
 */
export function slotElement(item: ShelfItem, isNew = false): HTMLElement {
  const slot = el("div", "slot");
  const slab = el("div", isNew ? "slab new" : "slab");
  const tier = rarityTier(item.rarity);
  if (tier) slab.classList.add(`tier-${tier}`);
  if (item.platinum) slab.classList.add("platinum");
  const insert = iconInsert(item, "slab-insert", item.title);
  if (item.platinum) insert.append(platinumLabel("platinum-band"));
  slab.append(gradeLabel(item, "grade slab-grade"), insert);
  slot.append(slab);
  return slot;
}

/** A level: its achievements over a rail, with a nameplate on the rail when `label` is given. */
export function railRow(trophy: boolean, label?: string): { row: HTMLElement; items: HTMLElement } {
  const row = el("div", trophy ? "row trophy" : "row");
  const items = el("div", "row-items");
  const rail = el("div", "rail");
  if (label) rail.append(el("span", "rail-label", label));
  row.append(items, rail);
  return { row, items };
}

/*
 * Exported pictures. Each has a fixed size, and the shelf is laid out afresh to fill it as well
 * as it can: its levels side by side in columns, or each level wrapped onto shorter rails,
 * whichever draws the slabs largest. A rail never holds both trophies and recent achievements.
 * Pictures are drawn at `FRAME_SCALE` times their size, so they stay sharp where they are shown
 * scaled down, as Steam does.
 */
export const FRAME_SCALE = 2;
/** Room around the shelf inside the frame, in CSS px; the bottom holds the mark. */
const FRAME_PAD = { top: 12, right: 18, bottom: 26, left: 18 };
/** Room above the shelf for a title. */
const TITLE_ROOM = 54;
/** The most the shelf is enlarged to fill the frame, before its icons blur. */
const FRAME_MAX_ZOOM = 1.6;
/** A level's height in the picture: the shelf's, less most of the room kept for lifting a slab. */
const FRAME_ROW_HEIGHT = 116;
/** The room between columns of levels, in CSS px. */
const FRAME_COLUMN_GAP = 24;
/** The shortest a level is wrapped to, in achievements a rail. */
const FRAME_MIN_RAIL = 3;
/**
 * How much larger a rearranged layout must draw the slabs to be chosen over the shelf's own
 * shape (its levels one above another, as long as on the shelf).
 */
const FRAME_REARRANGE_GAIN = 1.2;

/** A shelf's width with `perRail` achievements a rail; `--shelf-width` in shelf.css. */
export const railWidth = (perRail: number) => 64 + 76 * perRail;

/** One level of a shelf as drawn into a picture: its slots. */
export interface FrameLevel {
  trophy: boolean;
  slots: HTMLElement[];
}

export type FrameBackground =
  /** The setup windows' bench dark, as the Steam picture always had. */
  | { kind: "bench" }
  | { kind: "solid"; color: string }
  /** A full-bleed picture (a `data:` URL) behind the shelf, darkened by `dim` (0-1), blurred by `blur` px. */
  | { kind: "cinematic"; image: string | null; dim: number; blur: number };

export interface FrameOptions {
  /** The picture's size in CSS px; it is drawn at `FRAME_SCALE` times this. */
  width: number;
  height: number;
  background: FrameBackground;
  /** Whether the "Achievement Shelf" mark is printed in the corner. */
  mark: boolean;
  /** Printed above the shelf when given. */
  title?: string;
  subtitle?: string;
  /** Whether each kind of level gets its nameplate ("Trophies", "Recent") on its first rail. */
  labels: boolean;
  /** Achievements a rail and columns of rails; chosen to draw the slabs largest when left out. */
  perRail?: number | null;
  columns?: number | null;
}

/** How the levels are laid out in the picture. */
interface FrameLayout {
  /** Achievements a rail. */
  perRail: number;
  columns: number;
  zoom: number;
}

/** The rails `levels` make with `perRail` achievements a rail, each level wrapped separately. */
function railsOf(levels: FrameLevel[], perRail: number): FrameLevel[] {
  return levels.flatMap(({ trophy, slots }) =>
    Array.from({ length: Math.ceil(slots.length / perRail) }, (_, i) => ({
      trophy,
      slots: slots.slice(i * perRail, (i + 1) * perRail),
    })),
  );
}

function framePad(options: FrameOptions) {
  return { ...FRAME_PAD, top: FRAME_PAD.top + (options.title ? TITLE_ROOM : 0) };
}

/** The zoom that fits `rails` rails `perRail` long, in `columns`, into `room`. */
function fitZoom(room: { width: number; height: number }, perRail: number, rails: number, columns: number) {
  const tall = Math.ceil(rails / columns);
  return Math.min(
    room.width / (columns * railWidth(perRail) + (columns - 1) * FRAME_COLUMN_GAP),
    room.height / (tall * FRAME_ROW_HEIGHT),
    FRAME_MAX_ZOOM,
  );
}

/**
 * The layout that draws `levels` largest in the frame, within the options' overrides. Rails are
 * only ever shortened to an even share of the level (10 as 5 + 5, 7 as 4 + 3, never 10 as
 * 4 + 4 + 2), and a rearranged layout has to draw them `FRAME_REARRANGE_GAIN` times larger to
 * beat the shelf's own shape.
 */
function frameLayout(levels: FrameLevel[], perRow: number, options: FrameOptions): FrameLayout {
  const pad = framePad(options);
  const room = {
    width: Math.max(1, options.width - pad.left - pad.right),
    height: Math.max(1, options.height - pad.top - pad.bottom),
  };
  const widest = Math.max(1, ...levels.map((level) => level.slots.length));
  if (options.perRail) {
    const perRail = Math.min(Math.max(1, Math.round(options.perRail)), widest);
    const rails = Math.max(1, railsOf(levels, perRail).length);
    let columns = options.columns ? Math.min(Math.max(1, Math.round(options.columns)), rails) : 0;
    if (!columns) {
      columns = 1;
      for (let c = 2; c <= rails; c++) if (fitZoom(room, perRail, rails, c) > fitZoom(room, perRail, rails, columns) + 0.001) columns = c;
    }
    return { perRail, columns, zoom: fitZoom(room, perRail, rails, columns) };
  }
  let best: FrameLayout = { perRail: widest, columns: 1, zoom: 0 };
  let bestScore = 0;
  for (let parts = 1; parts <= 3; parts++) {
    const perRail = Math.ceil(perRow / parts);
    if (parts > 1 && perRail < FRAME_MIN_RAIL) break;
    // The last rail of a wrapped level is at most one short of the others.
    if (perRow - (parts - 1) * perRail < perRail - 1) continue;
    // A shelf whose levels are all short is laid out for the longest one it has.
    const width = Math.min(perRail, widest);
    const rails = Math.max(1, railsOf(levels, perRail).length);
    const fixed = options.columns ? Math.min(Math.max(1, Math.round(options.columns)), rails) : 0;
    for (let columns = fixed || 1; columns <= (fixed || rails); columns++) {
      const zoom = fitZoom(room, width, rails, columns);
      const score = parts === 1 && columns === 1 ? zoom : zoom / FRAME_REARRANGE_GAIN;
      if (score > bestScore + 0.001) {
        best = { perRail: width, columns, zoom };
        bestScore = score;
      }
    }
  }
  return best;
}

/** The background layers of a frame: a cinematic picture and the shade over it. */
function frameBackground(frame: HTMLElement, background: FrameBackground) {
  if (background.kind === "solid") {
    frame.classList.add("solid");
    frame.style.background = background.color;
  } else if (background.kind === "cinematic") {
    frame.classList.add("cinematic");
    frame.style.setProperty("--backdrop-dim", String(Math.min(Math.max(background.dim, 0), 1)));
    frame.style.setProperty("--backdrop-blur", `${Math.min(Math.max(background.blur, 0), 40)}px`);
    if (background.image) {
      const img = el("img", "export-backdrop");
      img.src = background.image;
      img.alt = "";
      frame.append(img);
    }
    frame.append(el("div", "export-shade"));
  }
}

/**
 * `levels` laid out in a picture as `options` ask. Returned in a plain holder, since
 * `renderCanvas` clears the style of the node it is given.
 */
export function exportFrame(levels: FrameLevel[], perRow: number, options: FrameOptions): HTMLElement {
  const filled = levels.filter((level) => level.slots.length > 0);
  const layout = frameLayout(filled, perRow, options);
  const rails = railsOf(filled, layout.perRail);
  const labelled = new Set<boolean>();
  const rows = rails.map(({ trophy, slots }) => {
    // Each kind is labelled on its first rail only, as on the shelf.
    const label = !options.labels || labelled.has(trophy) ? undefined : trophy ? "Trophies" : "Recent";
    labelled.add(trophy);
    const { row, items } = railRow(trophy, label);
    items.append(...slots);
    row.style.width = `${railWidth(layout.perRail) - 20}px`;
    return row;
  });
  const grid = el("div", "export-levels");
  grid.style.gridTemplateRows = `repeat(${Math.max(1, Math.ceil(rails.length / layout.columns))}, auto)`;
  grid.style.columnGap = `${FRAME_COLUMN_GAP}px`;
  grid.style.setProperty("--row-height", `${FRAME_ROW_HEIGHT}px`);
  grid.style.zoom = String(layout.zoom);
  grid.append(...rows);

  const frame = el("div", "export-frame");
  frame.style.width = `${options.width}px`;
  frame.style.height = `${options.height}px`;
  const pad = framePad(options);
  frame.style.padding = `${pad.top}px ${pad.right}px ${pad.bottom}px ${pad.left}px`;
  frameBackground(frame, options.background);
  if (options.title) {
    const heading = el("div", "export-heading");
    heading.style.left = `${FRAME_PAD.left + 6}px`;
    heading.style.top = `${FRAME_PAD.top + 8}px`;
    heading.append(el("div", "export-title", options.title));
    if (options.subtitle) heading.append(el("div", "export-subtitle", options.subtitle));
    frame.append(heading);
  }
  frame.append(grid);
  if (options.mark) frame.append(el("div", "share-mark export-frame-mark", "Achievement Shelf"));
  const holder = el("div", "");
  holder.append(frame);
  return holder;
}

/** The picture posted by the menu's "Post shelf to Steam profile...": a Featured Artwork Showcase. */
export const STEAM_FEATURED: Pick<FrameOptions, "width" | "height"> = { width: 630, height: 354 };

export const DEFAULT_FRAME: FrameOptions = {
  ...STEAM_FEATURED,
  background: { kind: "bench" },
  mark: true,
  labels: true,
};
