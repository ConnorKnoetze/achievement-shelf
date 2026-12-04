/*
 * A small drawing of the whole shelf that sets its levels by dragging. Levels stack bottom up as
 * on the shelf: recent levels on the floor, trophy levels above them, and the room still free
 * drawn as faint rails up to the most the shelf holds. Three handles change it:
 *
 * - the trophy tab, at the top of the brass levels: drag it up or down for trophy levels;
 * - the recent tab, at the top of the recent levels: drag it for recent levels, the trophy
 *   levels riding on top;
 * - the width tab, under the left end of the levels: drag it left for more achievements on each,
 *   right for fewer. The shelf sits in the screen's bottom-right corner and grows to the left, so
 *   the drawing lines its levels up on the right and widens leftward the same way.
 *
 * Each tab is a slider for the keyboard too (arrow keys, Home and End). The drawing follows the
 * pointer at once; the change is handed on when the pointer lets go (or shortly after the last
 * key press), so a pull across several levels redraws the shelf once.
 */

export interface MiniLevels {
  trophyRows: number;
  /** Recent levels. */
  rows: number;
  perRow: number;
}

export interface MiniLimits {
  maxLevels: number;
  minPerRow: number;
  maxPerRow: number;
}

/** One level's height in the drawing, and one slab's width with its gap. */
const PITCH = 16;
const SLOT = 13;
/** How long after the last key press a change is handed on. */
const KEY_SETTLE_MS = 400;

type Handle = "trophy" | "recent" | "width";

const div = (className: string) => {
  const node = document.createElement("div");
  node.className = className;
  return node;
};

export function miniShelf(root: HTMLElement, onSet: (levels: MiniLevels) => void) {
  root.classList.add("plan");
  const stage = div("plan-stage");
  const levelsEl = div("plan-levels");
  const widthBar = div("plan-width-bar");
  const tabs: Record<Handle, HTMLElement> = {
    trophy: div("plan-tab plan-tab-trophy"),
    recent: div("plan-tab plan-tab-recent"),
    width: div("plan-tab plan-tab-width"),
  };
  const caption = div("plan-caption");
  caption.textContent = "Drag the tabs to resize the shelf";
  caption.setAttribute("aria-hidden", "true");
  stage.append(levelsEl, widthBar, tabs.trophy, tabs.recent, tabs.width);
  root.append(caption, stage);
  for (const [handle, tab] of Object.entries(tabs) as [Handle, HTMLElement][]) {
    tab.tabIndex = 0;
    tab.setAttribute("role", "slider");
    tab.setAttribute("aria-orientation", handle === "width" ? "horizontal" : "vertical");
    tab.dataset.handle = handle;
  }
  tabs.trophy.setAttribute("aria-label", "Trophy levels");
  tabs.recent.setAttribute("aria-label", "Recent levels");
  tabs.width.setAttribute("aria-label", "Achievements per level");
  tabs.trophy.title = "Drag up or down to add or remove trophy levels";
  tabs.recent.title = "Drag up or down to add or remove recent levels";
  tabs.width.title = "Drag left to fit more achievements on each level, right for fewer";

  /** The saved levels, and the ones drawn (which run ahead while a handle is held). */
  let saved: MiniLevels | null = null;
  let shown: MiniLevels = { trophyRows: 1, rows: 0, perRow: 6 };
  let limits: MiniLimits = { maxLevels: 10, minPerRow: 3, maxPerRow: 10 };
  /** The held handle, and how far the pointer took hold of it from the edge it moves. */
  let held: { handle: Handle; pointerId: number; grab: number } | null = null;
  let keyTimer: number | undefined;
  /** Whether a key changed the drawing and the change hasn't been handed on yet. */
  let keyPending = false;

  const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

  /** The handle's value, and its limits given the other values. */
  function range(handle: Handle, levels: MiniLevels): [value: number, min: number, max: number] {
    if (handle === "trophy") return [levels.trophyRows, 1, limits.maxLevels - levels.rows];
    if (handle === "recent") return [levels.rows, 0, limits.maxLevels - levels.trophyRows];
    return [levels.perRow, limits.minPerRow, limits.maxPerRow];
  }

  function withValue(handle: Handle, value: number): MiniLevels {
    const [, min, max] = range(handle, shown);
    const v = clamp(value, min, max);
    if (handle === "trophy") return { ...shown, trophyRows: v };
    if (handle === "recent") return { ...shown, rows: v };
    return { ...shown, perRow: v };
  }

  function draw() {
    const { trophyRows, rows, perRow } = shown;
    const { maxLevels, maxPerRow } = limits;
    stage.style.setProperty("--levels", String(maxLevels));
    stage.style.setProperty("--slots", String(maxPerRow));
    stage.style.setProperty("--pitch", `${PITCH}px`);
    stage.style.setProperty("--slot", `${SLOT}px`);

    // Redrawn whole: at most ten levels of ten tiny slabs.
    const rowsEl: HTMLElement[] = [];
    for (let i = 0; i < maxLevels; i++) {
      const kind = i < rows ? "recent" : i < rows + trophyRows ? "trophy" : "room";
      const level = div(`plan-level ${kind}`);
      level.style.bottom = `${i * PITCH}px`;
      if (kind !== "room") {
        const slabs = div("plan-slabs");
        // Lined up on the right, so the slots a level could still hold lie to its left.
        for (let s = 0; s < maxPerRow; s++) slabs.append(div(s < maxPerRow - perRow ? "plan-slab spare" : "plan-slab"));
        level.append(slabs);
      }
      level.append(div("plan-rail"));
      level.style.setProperty("--rail", `${(kind === "room" ? maxPerRow : perRow) * SLOT + 6}px`);
      rowsEl.push(level);
    }
    levelsEl.replaceChildren(...rowsEl);

    tabs.recent.style.bottom = `${rows * PITCH}px`;
    tabs.trophy.style.bottom = `${(rows + trophyRows) * PITCH}px`;
    // The levels' left end, where the width tab hangs.
    const leftEnd = (maxPerRow - perRow) * SLOT;
    widthBar.style.left = `${leftEnd}px`;
    widthBar.style.height = `${(rows + trophyRows) * PITCH}px`;
    tabs.width.style.left = `${leftEnd}px`;

    label(tabs.trophy, trophyRows, trophyRows === 1 ? "trophy level" : "trophy levels");
    label(tabs.recent, rows, rows === 1 ? "recent level" : "recent levels");
    label(tabs.width, perRow, "per level");
    for (const handle of Object.keys(tabs) as Handle[]) {
      const [value, min, max] = range(handle, shown);
      tabs[handle].setAttribute("aria-valuenow", String(value));
      tabs[handle].setAttribute("aria-valuemin", String(min));
      tabs[handle].setAttribute("aria-valuemax", String(max));
    }
    root.classList.toggle("changed", !!saved && !same(saved, shown));
  }

  function label(tab: HTMLElement, value: number, words: string) {
    const figure = document.createElement("b");
    figure.className = "figure";
    figure.textContent = String(value);
    tab.replaceChildren(figure, ` ${words}`);
    tab.setAttribute("aria-valuetext", `${value} ${words}`);
  }

  const same = (a: MiniLevels, b: MiniLevels) => a.trophyRows === b.trophyRows && a.rows === b.rows && a.perRow === b.perRow;

  function commit() {
    window.clearTimeout(keyTimer);
    keyPending = false;
    if (saved && !same(saved, shown)) onSet({ ...shown });
  }

  /**
   * Where the edge a handle moves sits, along its axis: the levels' left end for the width tab,
   * the top of the trophy levels (the trophy tab's foot) or of the recent levels (the recent
   * tab's head).
   */
  function edgeOf(handle: Handle): number {
    const box = tabs[handle].getBoundingClientRect();
    if (handle === "width") return box.left + box.width / 2;
    return handle === "trophy" ? box.bottom : box.top;
  }

  /** The value the pointer points at for a handle, measured from the edge it took hold of. */
  function valueAt(handle: Handle, event: PointerEvent, grab: number): number {
    const box = levelsEl.getBoundingClientRect();
    if (handle === "width") return limits.maxPerRow - Math.round((event.clientX - grab - box.left) / SLOT);
    const lines = Math.round((box.bottom - (event.clientY - grab)) / PITCH);
    return handle === "trophy" ? lines - shown.rows : lines;
  }

  for (const [handle, tab] of Object.entries(tabs) as [Handle, HTMLElement][]) {
    tab.addEventListener("pointerdown", (event) => {
      if (event.button !== 0) return;
      // Held by the pointer, the tab isn't focused, so no keyboard ring shows while dragging.
      event.preventDefault();
      tab.setPointerCapture(event.pointerId);
      const edge = edgeOf(handle);
      held = { handle, pointerId: event.pointerId, grab: (handle === "width" ? event.clientX : event.clientY) - edge };
      root.classList.add("holding");
      tab.classList.add("held");
    });
    tab.addEventListener("pointermove", (event) => {
      if (!held || held.pointerId !== event.pointerId) return;
      const next = withValue(handle, valueAt(handle, event, held.grab));
      if (same(next, shown)) return;
      shown = next;
      draw();
    });
    const release = (event: PointerEvent) => {
      if (!held || held.pointerId !== event.pointerId) return;
      held = null;
      root.classList.remove("holding");
      tab.classList.remove("held");
      commit();
    };
    tab.addEventListener("pointerup", release);
    tab.addEventListener("pointercancel", release);
    tab.addEventListener("keydown", (event) => {
      const [value, min, max] = range(handle, shown);
      // The width grows leftward, as the shelf does, so Left adds and Right takes away.
      const up = handle === "width" ? "ArrowLeft" : "ArrowUp";
      const down = handle === "width" ? "ArrowRight" : "ArrowDown";
      let next: number;
      if (event.key === up || event.key === "PageUp") next = value + 1;
      else if (event.key === down || event.key === "PageDown") next = value - 1;
      else if (event.key === "Home") next = min;
      else if (event.key === "End") next = max;
      else return;
      event.preventDefault();
      shown = withValue(handle, next);
      draw();
      keyPending = true;
      window.clearTimeout(keyTimer);
      keyTimer = window.setTimeout(commit, KEY_SETTLE_MS);
    });
    tab.addEventListener("blur", commit);
  }

  return {
    /**
     * Shows the saved levels. While a handle is held, or a key change waits to be handed on, the
     * drawing keeps the user's change rather than snapping back.
     */
    show(levels: MiniLevels, next: MiniLimits) {
      saved = { ...levels };
      limits = next;
      if (held || keyPending) return;
      shown = { ...levels };
      draw();
    },
  };
}
