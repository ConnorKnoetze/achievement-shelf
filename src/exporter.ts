/*
 * The exporter: a set of pictures of shelves to post to Steam, save as PNGs (GIFs when a
 * backdrop is animated) or copy. Each
 * picture shows the main shelf or a game shelf, framed and laid out as its options say, and
 * the selected one is previewed live. Game shelves are made here too: one game's achievements,
 * curated onto rails, drawn in front of the game's store art. They are saved by the backend
 * (src-tauri/src/game_shelves.rs); the set of pictures is kept in this window's storage.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { formatDuration } from "./playtime";
import { gradeLabel } from "./rarity";
import { pngBase64, renderCanvas } from "./share";
import { uiScaleControls } from "./uiscale";
import {
  el,
  exportFrame,
  FRAME_SCALE,
  gameKeyOf,
  keyOf,
  slotElement,
  type FrameBackground,
  type FrameLevel,
  type FrameOptions,
  type ShelfItem,
  type Source,
  type TrophyKey,
} from "./slabs";

interface Shelf {
  rows: number;
  trophyRows: number;
  perRow: number;
  trophies: ShelfItem[][];
  items: ShelfItem[];
}

type Backdrop = { kind: "banner" } | { kind: "store"; url: string } | { kind: "file"; name: string };

interface GameShelf {
  id: string;
  name: string;
  gameKeys: string[];
  levels: TrophyKey[][];
  perRow: number;
  backdrop: Backdrop | null;
  backdropDim: number;
  backdropBlur: number;
}

interface GameShelfView {
  shelf: GameShelf;
  levels: ShelfItem[][];
  banner: string | null;
  gameName: string;
  playtime: number | null;
}

interface StoreArt {
  kind: "hero" | "background" | "screenshot";
  url: string;
  thumb: string;
}

interface PickerItem extends Omit<ShelfItem, "iconUrl"> {
  group?: string;
  gameHidden?: boolean;
}

interface PickerData {
  items: PickerItem[];
  covers: Record<string, string>;
  playtimes: Record<string, number>;
}

/** One game in the editor's list: its copies on each launcher and their achievements. */
interface Game {
  key: string;
  name: string;
  copies: { key: string; source: Source; gameId: string }[];
  items: PickerItem[];
}

/*
 * Sizes are what the picture is laid out at, in CSS px; it is drawn at FRAME_SCALE times that.
 */
const PRESETS = {
  "steam-featured": { label: "Steam: Featured Artwork", width: 630, height: 354 },
  "steam-artwork": { label: "Steam: Artwork Showcase", width: 506, height: 285 },
  wide: { label: "Wide 16:9", width: 960, height: 540 },
  square: { label: "Square", width: 540, height: 540 },
  portrait: { label: "Portrait 4:5", width: 540, height: 675 },
  banner: { label: "Banner 3:1", width: 750, height: 250 },
  custom: { label: "Custom size", width: 0, height: 0 },
} as const;
type PresetId = keyof typeof PRESETS;
/** A custom picture's size, in pixels of the PNG. */
const CUSTOM_MIN = 300;
const CUSTOM_MAX = 4000;

type BackgroundKind = "bench" | "solid" | "cinematic";

/** One picture in the set. */
interface ImageSpec {
  id: string;
  name: string;
  source: { kind: "main" } | { kind: "game"; shelfId: string };
  preset: PresetId;
  /** A custom picture's size, in pixels of the PNG. */
  customWidth: number;
  customHeight: number;
  /** For the main shelf: how many of its trophy and recent levels go in; `null` for all. */
  trophyLevels: number | null;
  recentLevels: number | null;
  /** Achievements a level and columns of levels; `null` to fit them as large as they go. */
  perRail: number | null;
  columns: number | null;
  background: BackgroundKind;
  color: string;
  /** The cinematic backdrop's darkening and blur; `null` for the game shelf's own (or the default). */
  dim: number | null;
  blur: number | null;
  /** For the main shelf: the kept picture (see `save_backdrop`) drawn behind it, if any. */
  picture: string | null;
  mark: boolean;
  /** Printed above the shelf; `null` for the default (a game shelf's name, none for the main shelf). */
  title: string | null;
  /** A line of figures under the title: achievements, platinum, time played. */
  stats: boolean;
  /** The "Trophies" and "Recent" nameplates on the levels. */
  labels: boolean;
}

/** How much a main shelf's picture is darkened and blurred until the user says otherwise. */
const PICTURE_DIM = 0.35;
const PICTURE_BLUR = 0;

const STORE_KEY = "exporter.images.v1";
const SELECTED_KEY = "exporter.selected";
const SCOPE_KEY = "exporter.scope";

const byId = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const imageListEl = byId<HTMLUListElement>("image-list");
const addMainEl = byId<HTMLButtonElement>("add-main");
const shelfListEl = byId<HTMLUListElement>("shelf-list");
const newShelfEl = byId<HTMLButtonElement>("new-shelf");
const stageEl = byId<HTMLDivElement>("stage");
const stageSizeEl = byId<HTMLParagraphElement>("stage-size");
const optionsEl = byId<HTMLElement>("options");
const statusEl = byId<HTMLParagraphElement>("status");
const scopeEl = byId<HTMLDivElement>("scope");
const copyEl = byId<HTMLButtonElement>("copy");
const saveEl = byId<HTMLButtonElement>("save");
const postEl = byId<HTMLButtonElement>("post");
const postConfirmEl = byId<HTMLDialogElement>("post-confirm");
const postConfirmOkEl = byId<HTMLButtonElement>("post-confirm-ok");
const postConfirmReplaceEl = byId<HTMLSpanElement>("post-confirm-replace");
const postProgressEl = byId<HTMLDialogElement>("post-progress");
const postProgressTitleEl = byId<HTMLHeadingElement>("post-progress-title");
const postProgressStatusEl = byId<HTMLParagraphElement>("post-progress-status");
const postProgressBarEl = byId<HTMLDivElement>("post-progress-bar");
const postProgressCloseEl = byId<HTMLButtonElement>("post-progress-close");
const postProgressVideoEl = postProgressEl.querySelector("video")!;
const picturesView = byId<HTMLDivElement>("pictures-view");
const editorView = byId<HTMLDivElement>("editor-view");

let mainShelf: Promise<Shelf> | null = null;
let gameShelves: GameShelf[] = [];
const views = new Map<string, Promise<GameShelfView>>();
let images: ImageSpec[] = [];
let selectedId: string | null = null;
let busy = false;
/** Whether Copy, Save and Post take the selected picture or every one in the list. */
let scope: "one" | "all" = localStorage.getItem(SCOPE_KEY) === "all" ? "all" : "one";
/** Whether "More options" is open; the options are redrawn often, so it is kept here. */
let moreOpen = false;

const newId = () => Math.random().toString(36).slice(2, 10);
const clamp = (value: number, min: number, max: number) => Math.min(Math.max(value, min), max);

function showStatus(target: HTMLElement, text: string) {
  target.textContent = text;
}

/* ---------------------------------------------------------------- Data */

function loadMainShelf(): Promise<Shelf> {
  mainShelf ??= invoke<Shelf>("get_shelf");
  mainShelf.catch(() => (mainShelf = null));
  return mainShelf;
}

function loadView(shelfId: string): Promise<GameShelfView> {
  let view = views.get(shelfId);
  if (!view) {
    view = invoke<GameShelfView>("get_game_shelf_view", { id: shelfId });
    view.catch(() => views.delete(shelfId));
    views.set(shelfId, view);
  }
  return view;
}

/** Pictures as `data:` URLs, by what names them, so choosing between them is quick. */
const imageCache = new Map<string, Promise<string | null>>();

function cachedImage(key: string, load: () => Promise<string | null>): Promise<string | null> {
  let url = imageCache.get(key);
  if (!url) {
    url = load().catch(() => null);
    imageCache.set(key, url);
  }
  return url;
}

const storeImage = (url: string) => cachedImage(`store:${url}`, () => invoke<string | null>("get_store_image", { url }));
const keptBackdrop = (name: string) => cachedImage(`file:${name}`, () => invoke<string | null>("get_backdrop", { name }));

/** Keeps a picture file the user chose in the backend's backdrops and returns its name. */
async function keepPicture(file: File): Promise<string> {
  const base64 = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(",", 2)[1] ?? "");
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
  return invoke<string>("save_backdrop", { image: base64 });
}

/** The picture a backdrop stands for; a game shelf without one uses its banner. */
async function backdropImage(backdrop: Backdrop | null, banner: string | null): Promise<string | null> {
  if (backdrop?.kind === "store") return (await storeImage(backdrop.url)) ?? banner;
  if (backdrop?.kind === "file") return (await keptBackdrop(backdrop.name)) ?? banner;
  return banner;
}

/* ---------------------------------------------------------------- The set */

function defaults(source: ImageSpec["source"], name: string): ImageSpec {
  const game = source.kind === "game";
  return {
    id: newId(),
    name,
    source,
    preset: "steam-featured",
    customWidth: 1920,
    customHeight: 1080,
    trophyLevels: null,
    recentLevels: null,
    perRail: null,
    columns: null,
    background: game ? "cinematic" : "bench",
    color: "#14161a",
    dim: null,
    blur: null,
    picture: null,
    mark: true,
    title: null,
    stats: game,
    labels: !game,
  };
}

function saveSet() {
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(images));
    if (selectedId) localStorage.setItem(SELECTED_KEY, selectedId);
  } catch {
    // Storage full or unavailable: the set lasts as long as the window.
  }
}

/** The set as it was left, without pictures of game shelves deleted since. */
function restoreSet() {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(STORE_KEY) ?? "[]");
    if (Array.isArray(saved)) {
      images = saved
        .filter((spec): spec is ImageSpec => typeof spec === "object" && spec !== null && "source" in spec && "id" in spec)
        .map((spec) => ({ ...defaults(spec.source, String(spec.name ?? "")), ...spec }))
        .filter((spec) => spec.preset in PRESETS)
        .filter((spec) => spec.source.kind === "main" || gameShelves.some((s) => s.id === (spec.source as { shelfId: string }).shelfId));
    }
    selectedId = localStorage.getItem(SELECTED_KEY);
  } catch {
    images = [];
  }
  if (images.length === 0) images = [defaults({ kind: "main" }, "My shelf")];
  if (!images.some((spec) => spec.id === selectedId)) selectedId = images[0].id;
}

const selected = () => images.find((spec) => spec.id === selectedId) ?? null;
const shelfOf = (spec: ImageSpec) =>
  spec.source.kind === "game" ? gameShelves.find((s) => s.id === (spec.source as { shelfId: string }).shelfId) ?? null : null;

function sizeOf(spec: ImageSpec): { width: number; height: number } {
  if (spec.preset === "custom") {
    return {
      width: clamp(Math.round(spec.customWidth), CUSTOM_MIN, CUSTOM_MAX) / FRAME_SCALE,
      height: clamp(Math.round(spec.customHeight), CUSTOM_MIN, CUSTOM_MAX) / FRAME_SCALE,
    };
  }
  const { width, height } = PRESETS[spec.preset];
  return { width, height };
}

function addImage(spec: ImageSpec) {
  images.push(spec);
  selectedId = spec.id;
  changed({ list: true, options: true });
}

/** Takes `spec` out of the set; the selection stays put unless it was `spec`. */
function removeImage(spec: ImageSpec) {
  if (images.length <= 1) return;
  images = images.filter((s) => s !== spec);
  if (!images.some((s) => s.id === selectedId)) selectedId = images[0]?.id ?? null;
  changed({ list: true, options: true });
}

/** Puts a copy of `spec` just after it in the set, and selects the copy. */
function duplicateImage(spec: ImageSpec) {
  const copy = { ...structuredClone(spec), id: newId(), name: `${spec.name} copy` };
  images.splice(images.indexOf(spec) + 1, 0, copy);
  selectedId = copy.id;
  changed({ list: true, options: true });
}

/** Moves `spec` to index `to` of the set (counted before it is taken out), keeping focus on its card. */
function moveImage(spec: ImageSpec, to: number) {
  const from = images.indexOf(spec);
  if (from < 0) return;
  const at = clamp(to > from ? to - 1 : to, 0, images.length - 1);
  if (at === from) return;
  images.splice(from, 1);
  images.splice(at, 0, spec);
  const refocus = imageListEl.contains(document.activeElement);
  changed({ list: true });
  if (refocus) imageListEl.querySelector<HTMLElement>(`[data-id="${spec.id}"] .ex-image-pick`)?.focus();
}

/** Deletes game shelf `id` for good, and takes the pictures of it out of the set. */
async function deleteShelf(id: string) {
  await invoke("delete_game_shelf", { id }).catch(console.error);
  gameShelves = gameShelves.filter((s) => s.id !== id);
  views.delete(id);
  images = images.filter((spec) => spec.source.kind !== "game" || spec.source.shelfId !== id);
  if (images.length === 0) images = [defaults({ kind: "main" }, "My shelf")];
  if (!images.some((spec) => spec.id === selectedId)) selectedId = images[0].id;
  changed({ list: true, options: true });
}

/* The right-click menu of a card in the set. A popover, so a click elsewhere or Escape closes it. */
const cardMenuEl = el("div", "ex-menu");
cardMenuEl.popover = "auto";
cardMenuEl.setAttribute("role", "menu");
document.body.append(cardMenuEl);

cardMenuEl.addEventListener("keydown", (event) => {
  if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
  event.preventDefault();
  const items = [...cardMenuEl.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
  const at = items.indexOf(document.activeElement as HTMLButtonElement);
  const step = event.key === "ArrowDown" ? 1 : -1;
  items[(at + step + items.length) % items.length]?.focus();
});

function openCardMenu(spec: ImageSpec, x: number, y: number) {
  const item = (label: string, run: (event: MouseEvent) => void, options: { disabled?: boolean; danger?: boolean } = {}) => {
    const button = el("button", options.danger ? "ex-menu-item danger" : "ex-menu-item", label);
    button.type = "button";
    button.setAttribute("role", "menuitem");
    button.disabled = Boolean(options.disabled);
    button.addEventListener("click", run);
    return button;
  };
  const close = () => cardMenuEl.hidePopover();
  const shelf = shelfOf(spec);
  const items: HTMLElement[] = [
    // The main shelf is arranged in the trophy picker; a game shelf in the editor here.
    item("Edit shelf", () => {
      close();
      if (shelf) void openEditor(shelf);
      else void invoke("open_trophy_picker").catch((err) => showStatus(statusEl, String(err)));
    }),
    item("Duplicate", () => {
      close();
      duplicateImage(spec);
    }),
    item(
      "Move up",
      () => {
        close();
        moveImage(spec, images.indexOf(spec) - 1);
      },
      { disabled: images.indexOf(spec) === 0 },
    ),
    item(
      "Move down",
      () => {
        close();
        moveImage(spec, images.indexOf(spec) + 2);
      },
      { disabled: images.indexOf(spec) === images.length - 1 },
    ),
    item(
      "Remove from set",
      (event) => {
        // Asks for a second click, as "Delete game shelf" does.
        const button = event.currentTarget as HTMLButtonElement;
        if (button.dataset.armed !== "true") {
          button.dataset.armed = "true";
          button.textContent = "Click again to remove";
          return;
        }
        close();
        removeImage(spec);
      },
      { disabled: images.length <= 1 },
    ),
  ];
  if (shelf) {
    // Asks for a second click rather than a dialog, as the editor's delete does.
    let armed = false;
    const remove = item(
      "Delete game shelf",
      () => {
        if (!armed) {
          armed = true;
          remove.textContent = "Click again to delete";
          return;
        }
        close();
        void deleteShelf(shelf.id);
      },
      { danger: true },
    );
    items.push(el("div", "ex-menu-rule"), remove);
  }
  cardMenuEl.replaceChildren(...items);
  cardMenuEl.showPopover();
  // Kept inside the window, flipped up or left near its edges.
  const { width, height } = cardMenuEl.getBoundingClientRect();
  const left = x + width > innerWidth - 4 ? Math.max(4, x - width) : x;
  const top = y + height > innerHeight - 4 ? Math.max(4, y - height) : y;
  cardMenuEl.style.left = `${left}px`;
  cardMenuEl.style.top = `${top}px`;
  cardMenuEl.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
}

/** Redraws what a change touched, and keeps the set. */
function changed(what: { list?: boolean; options?: boolean } = {}) {
  saveSet();
  if (what.list) renderList();
  if (what.options) renderOptions();
  schedulePreview();
  updateBar();
}

/** How far the pointer moves before a press on a card becomes a drag, in pixels. */
const CARD_DRAG_THRESHOLD = 4;
const LIFT_EASING = "cubic-bezier(0.16, 1, 0.3, 1)";
const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/**
 * A card being dragged to a new place in the set, carried as the picker carries a slab: a copy
 * follows the pointer while the card's own place, faded, moves through the list. Pointer events
 * rather than HTML drag and drop, which the window's file-drop handling swallows on Windows.
 */
let cardDrag: {
  spec: ImageSpec;
  li: HTMLElement;
  pointerId: number;
  startY: number;
  /** The copy following the pointer, once the press has become a drag. */
  ghost: HTMLElement | null;
  /** The other cards top to bottom, with their middles as if the carried card were not there. */
  others: { li: HTMLElement; middle: number }[];
  /** Where among `others` the card would land. */
  slot: number;
  /** How far the copy may move up and down, keeping it within the cards. */
  minDy: number;
  maxDy: number;
} | null = null;

function startCardDrag(event: PointerEvent, spec: ImageSpec, li: HTMLElement) {
  if (event.button !== 0 || images.length < 2 || (event.target as Element).closest(".ex-image-remove")) return;
  // The pointer is captured only once the press becomes a drag: captured from the start, a
  // plain click would land on the list rather than the card's button, and not select it.
  cardDrag = { spec, li, pointerId: event.pointerId, startY: event.clientY, ghost: null, others: [], slot: 0, minDy: 0, maxDy: 0 };
}

function moveCardDrag(event: PointerEvent) {
  const d = cardDrag;
  if (!d || event.pointerId !== d.pointerId) return;
  // Let go outside the list before the drag began, so it never heard the release.
  if (event.buttons === 0) return endCardDrag(false);
  const dy = event.clientY - d.startY;
  if (!d.ghost) {
    if (Math.abs(dy) < CARD_DRAG_THRESHOLD) return;
    // Captured on the list, which stays put while the card moves through it.
    imageListEl.setPointerCapture(d.pointerId);
    const cards = [...imageListEl.querySelectorAll<HTMLElement>(".ex-image")];
    const from = cards.indexOf(d.li);
    const step = cards.length > 1 ? cards[1].getBoundingClientRect().top - cards[0].getBoundingClientRect().top : 0;
    d.slot = from;
    d.others = cards
      .filter((li) => li !== d.li)
      .map((li, i) => {
        const rect = li.getBoundingClientRect();
        return { li, middle: rect.top + rect.height / 2 - (i >= from ? step : 0) };
      });
    const box = d.li.getBoundingClientRect();
    d.minDy = cards[0].getBoundingClientRect().top - box.top;
    d.maxDy = cards[cards.length - 1].getBoundingClientRect().bottom - box.bottom;
    const ghost = d.li.cloneNode(true) as HTMLElement;
    ghost.classList.add("drag-ghost");
    ghost.style.left = `${box.left}px`;
    ghost.style.top = `${box.top}px`;
    ghost.style.width = `${box.width}px`;
    document.body.append(ghost);
    d.ghost = ghost;
    d.li.classList.add("drag-source");
    imageListEl.classList.add("dragging");
  }
  d.ghost.style.transform = `translateY(${clamp(dy, d.minDy, d.maxDy)}px)`;
  const slot = d.others.filter((o) => o.middle < event.clientY).length;
  if (slot === d.slot) return;
  d.slot = slot;
  // The cards slide from where they were to their new places, rather than jumping.
  const cards = [...imageListEl.querySelectorAll<HTMLElement>(".ex-image")];
  const before = new Map(cards.map((card) => [card, card.getBoundingClientRect().top]));
  imageListEl.insertBefore(d.li, d.others[slot]?.li ?? null);
  if (reducedMotion()) return;
  for (const card of cards) {
    const shift = before.get(card)! - card.getBoundingClientRect().top;
    if (shift) card.animate([{ transform: `translateY(${shift}px)` }, { transform: "none" }], { duration: 180, easing: LIFT_EASING });
  }
}

/** Ends the drag, keeping the card where it was carried when `drop`, else putting it back. */
function endCardDrag(drop: boolean) {
  const d = cardDrag;
  if (!d) return;
  cardDrag = null;
  if (imageListEl.hasPointerCapture(d.pointerId)) imageListEl.releasePointerCapture(d.pointerId);
  const ghost = d.ghost;
  if (!ghost) return;
  imageListEl.classList.remove("dragging");
  const from = images.indexOf(d.spec);
  // `moveImage` counts the card itself; `slot` counts only the others.
  if (drop) moveImage(d.spec, d.slot <= from ? d.slot : d.slot + 1);
  // Redrawn either way, which also puts a cancelled card back in its place.
  if (!drop || d.slot === from) changed({ list: true });
  const card = imageListEl.querySelector<HTMLElement>(`[data-id="${d.spec.id}"]`);
  if (!card || reducedMotion()) return ghost.remove();
  // Glides into the card's place, then shows the card again.
  card.classList.add("drag-source");
  const to = card.getBoundingClientRect();
  const finish = () => {
    ghost.remove();
    card.classList.remove("drag-source");
  };
  ghost
    .animate([{ transform: ghost.style.transform }, { transform: `translateY(${to.top - parseFloat(ghost.style.top)}px)` }], {
      duration: 180,
      easing: LIFT_EASING,
      fill: "forwards",
    })
    .finished.then(finish, finish);
}

imageListEl.addEventListener("pointermove", moveCardDrag);
imageListEl.addEventListener("pointerup", () => endCardDrag(true));
imageListEl.addEventListener("pointercancel", () => endCardDrag(false));
imageListEl.addEventListener("lostpointercapture", () => endCardDrag(false));

function renderList() {
  imageListEl.replaceChildren(
    ...images.map((spec, index) => {
      const li = el("li", spec.id === selectedId ? "ex-image selected" : "ex-image");
      li.dataset.id = spec.id;
      // Dragged into a new place; Alt+Up and Alt+Down, or the card menu, do the same from the keyboard.
      li.addEventListener("pointerdown", (event) => startCardDrag(event, spec, li));
      const pick = el("button", "ex-image-pick");
      pick.type = "button";
      pick.setAttribute("aria-pressed", String(spec.id === selectedId));
      // The counts need the shelf loaded; the card fills them in when it is.
      const meta = el("span", "ex-image-meta", " ");
      void countsLine(spec)
        .then((text) => (meta.textContent = text))
        .catch(() => undefined);
      pick.append(el("span", "ex-image-name", spec.name || "Untitled"), meta);
      pick.addEventListener("click", () => {
        selectedId = spec.id;
        changed({ list: true, options: true });
      });
      pick.addEventListener("keydown", (event) => {
        if (!event.altKey || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
        event.preventDefault();
        moveImage(spec, event.key === "ArrowUp" ? index - 1 : index + 2);
      });
      li.addEventListener("contextmenu", (event) => {
        event.preventDefault();
        // From the keyboard (the menu key) there is no pointer, so the menu opens at the card.
        const fromKey = event.clientX === 0 && event.clientY === 0;
        const rect = li.getBoundingClientRect();
        openCardMenu(spec, fromKey ? rect.left + 12 : event.clientX, fromKey ? rect.bottom : event.clientY);
      });
      li.append(pick);
      // The set keeps at least one shelf, as "Remove from set" does.
      if (images.length > 1) {
        const remove = el("button", "ex-image-remove");
        remove.type = "button";
        remove.innerHTML = CROSS;
        remove.title = "Remove from set";
        const label = `Remove ${spec.name || "Untitled"} from the set`;
        remove.setAttribute("aria-label", label);
        // Asks for a second click rather than a dialog, as deleting a game shelf does.
        const disarm = () => {
          if (!remove.classList.contains("armed")) return;
          remove.classList.remove("armed");
          remove.innerHTML = CROSS;
          remove.title = "Remove from set";
          remove.setAttribute("aria-label", label);
        };
        remove.addEventListener("click", () => {
          if (remove.classList.contains("armed")) return removeImage(spec);
          remove.classList.add("armed");
          remove.textContent = "Confirm";
          remove.title = "Click again to remove";
          remove.setAttribute("aria-label", `Click again to remove ${spec.name || "Untitled"} from the set`);
        });
        remove.addEventListener("blur", disarm);
        li.addEventListener("pointerleave", disarm);
        li.append(remove);
      }
      return li;
    }),
  );
  shelfListEl.replaceChildren(
    ...gameShelves.map((shelf) => {
      const li = el("li", "ex-shelf");
      const count = shelf.levels.reduce((n, level) => n + level.length, 0);
      li.append(el("span", "ex-shelf-name", shelf.name), el("span", "ex-shelf-meta muted", `${count}`));
      const add = el("button", "link", "Add");
      add.type = "button";
      add.setAttribute("aria-label", `Add ${shelf.name} to the set`);
      add.addEventListener("click", () => addImage(defaults({ kind: "game", shelfId: shelf.id }, shelf.name)));
      const edit = el("button", "link", "Edit");
      edit.type = "button";
      edit.setAttribute("aria-label", `Edit ${shelf.name}`);
      edit.addEventListener("click", () => void openEditor(shelf));
      li.append(add, edit);
      return li;
    }),
  );
  if (gameShelves.length === 0) shelfListEl.append(el("li", "ex-empty muted", "Curate one game's achievements in front of its store art."));
}

function updateBar() {
  const all = scope === "all" && images.length > 1;
  scopeEl.hidden = images.length <= 1;
  for (const button of scopeEl.querySelectorAll<HTMLButtonElement>("button")) {
    button.setAttribute("aria-pressed", String(button.dataset.scope === (all ? "all" : "one")));
    if (button.dataset.scope === "all") button.textContent = `All ${images.length}`;
  }
  saveEl.disabled = busy || (!all && !selected());
  postEl.disabled = busy || (!all && !selected());
  // The clipboard holds one picture.
  copyEl.disabled = busy || all || !selected();
  // Animated backdrops are saved and posted moving; the clipboard takes a still.
  const current = selected();
  const animated = current !== null && animatedBackdrop(current) !== null;
  copyEl.title = all
    ? "Copy takes one shelf at a time. Choose This shelf."
    : animated
      ? "Copies a still picture. Save or Post keeps the backdrop moving."
      : "";
  if (all) saveEl.textContent = images.some((spec) => animatedBackdrop(spec)) ? "Save pictures..." : "Save PNGs...";
  else saveEl.textContent = animated ? "Save GIF..." : "Save PNG...";
  postEl.textContent = all ? `Post ${images.length} to Steam` : "Post to Steam";
}

/* ---------------------------------------------------------------- Options */

function group(title: string, ...children: HTMLElement[]): HTMLElement {
  const section = el("section", "ex-group");
  section.append(el("h3", "ex-group-title", title), ...children);
  return section;
}

function row(label: string, control: HTMLElement, hint?: string): HTMLElement {
  const wrap = el("div", "ex-row");
  const text = el("span", "ex-row-text");
  text.append(el("span", "setting-label", label));
  if (hint) text.append(el("span", "setting-hint", hint));
  wrap.append(text, control);
  return wrap;
}

function segmented<T extends string>(label: string, choices: [T, string][], value: T, set: (value: T) => void): HTMLElement {
  const seg = el("div", "seg");
  seg.setAttribute("role", "group");
  seg.setAttribute("aria-label", label);
  for (const [choice, text] of choices) {
    const button = el("button", "", text);
    button.type = "button";
    button.setAttribute("aria-pressed", String(choice === value));
    button.addEventListener("click", () => set(choice));
    seg.append(button);
  }
  return seg;
}

const PLUS = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 6v12M6 12h12" /></svg>';
const MINUS = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 12h12" /></svg>';
const CROSS = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 7l10 10M17 7L7 17" /></svg>';

/** A stepper showing `value`, or `empty` for `null`, between `min` and `max`. */
function stepper(label: string, value: number | null, min: number, max: number, set: (value: number | null) => void, empty = "All") {
  const wrap = el("div", "stepper");
  wrap.setAttribute("role", "group");
  wrap.setAttribute("aria-label", label);
  const less = el("button", "");
  less.type = "button";
  less.innerHTML = MINUS;
  less.setAttribute("aria-label", `Fewer: ${label}`);
  const out = el("output", "figure", value === null ? empty : String(value));
  const more = el("button", "");
  more.type = "button";
  more.innerHTML = PLUS;
  more.setAttribute("aria-label", `More: ${label}`);
  const current = value ?? max;
  less.disabled = current <= min;
  more.disabled = value === null || current >= max;
  less.addEventListener("click", () => set(Math.max(min, current - 1)));
  more.addEventListener("click", () => set(current + 1 >= max ? null : current + 1));
  wrap.append(less, out, more);
  return wrap;
}

function toggle(label: string, checked: boolean, set: (checked: boolean) => void, hint?: string): HTMLElement {
  const wrap = el("label", "ex-row toggle");
  const text = el("span", "ex-row-text");
  text.append(el("span", "setting-label", label));
  if (hint) text.append(el("span", "setting-hint", hint));
  const input = document.createElement("input");
  input.type = "checkbox";
  input.setAttribute("role", "switch");
  input.checked = checked;
  input.addEventListener("change", () => set(input.checked));
  wrap.append(text, input);
  return wrap;
}

function slider(label: string, value: number, min: number, max: number, step: number, set: (value: number) => void) {
  const input = document.createElement("input");
  input.type = "range";
  input.min = String(min);
  input.max = String(max);
  input.step = String(step);
  input.value = String(value);
  input.setAttribute("aria-label", label);
  const fill = () => input.style.setProperty("--fill", `${((Number(input.value) - min) / (max - min)) * 100}%`);
  fill();
  input.addEventListener("input", () => {
    fill();
    set(Number(input.value));
  });
  return row(label, input);
}

function textInput(label: string, value: string, placeholder: string, set: (value: string) => void): HTMLElement {
  const wrap = el("label", "ex-field");
  const input = el("input", "input");
  input.type = "text";
  input.maxLength = 80;
  input.value = value;
  input.placeholder = placeholder;
  input.addEventListener("input", () => set(input.value));
  wrap.append(el("span", "setting-label", label), input);
  return wrap;
}

async function renderOptions() {
  const spec = selected();
  if (!spec) {
    optionsEl.replaceChildren(el("p", "muted", "Add a shelf to the set."));
    return;
  }
  const shelf = shelfOf(spec);
  const update = (change: Partial<ImageSpec>, what: { list?: boolean; options?: boolean } = { options: true }) => {
    Object.assign(spec, change);
    changed(what);
  };

  const nameInput = textInput("Name", spec.name, "Untitled", (name) => {
    spec.name = name;
    saveSet();
    const current = imageListEl.querySelector(".ex-image.selected .ex-image-name");
    if (current) current.textContent = name || "Untitled";
  });

  const presets = el("select", "select");
  presets.setAttribute("aria-label", "Size");
  for (const [id, preset] of Object.entries(PRESETS)) presets.append(new Option(preset.label, id, false, id === spec.preset));
  presets.addEventListener("change", () => update({ preset: presets.value as PresetId }, { list: true, options: true }));
  const sizeGroup = group("Size", presets);
  if (spec.preset === "custom") {
    const custom = el("div", "ex-custom");
    for (const [key, label] of [["customWidth", "Width"], ["customHeight", "Height"]] as const) {
      const input = el("input", "input");
      input.type = "number";
      input.min = String(CUSTOM_MIN);
      input.max = String(CUSTOM_MAX);
      input.value = String(spec[key]);
      input.setAttribute("aria-label", `${label} in pixels`);
      input.addEventListener("change", () => {
        input.value = String(clamp(Math.round(Number(input.value) || spec[key]), CUSTOM_MIN, CUSTOM_MAX));
        update({ [key]: Number(input.value) }, {});
      });
      custom.append(input);
      if (key === "customWidth") custom.append(el("span", "muted", "×"));
    }
    custom.append(el("span", "muted", "px"));
    sizeGroup.append(custom);
  }

  const content: HTMLElement[] = [];
  if (shelf) {
    const edit = el("button", "btn", "Edit game shelf");
    edit.type = "button";
    edit.addEventListener("click", () => void openEditor(shelf));
    content.push(row(shelf.name, edit, "Its achievements and art"));
  } else {
    const main = await loadMainShelf().catch(() => null);
    if (selected() !== spec) return;
    const trophyMax = main?.trophyRows ?? 1;
    const recentMax = main?.rows ?? 0;
    content.push(
      row("Trophy levels", stepper("Trophy levels", spec.trophyLevels, 0, trophyMax, (v) => update({ trophyLevels: v }, { list: true, options: true }))),
    );
    if (recentMax > 0) {
      content.push(row("Recent levels", stepper("Recent levels", spec.recentLevels, 0, recentMax, (v) => update({ recentLevels: v }, { list: true, options: true }))));
    }
  }
  const layoutAuto = spec.perRail === null && spec.columns === null;
  const layout: HTMLElement[] = [];
  layout.push(
    row(
      "Layout",
      segmented("Layout", [["auto", "Best fit"], ["custom", "Custom"]], layoutAuto ? "auto" : "custom", (choice) =>
        update(choice === "auto" ? { perRail: null, columns: null } : { perRail: 6, columns: 1 }),
      ),
    ),
  );
  if (!layoutAuto) {
    layout.push(
      row("Per level", stepper("Achievements per level", spec.perRail, 1, 12, (v) => update({ perRail: v ?? 12 }), "12")),
      row("Columns", stepper("Columns of levels", spec.columns, 1, 4, (v) => update({ columns: v ?? 4 }), "4")),
    );
  }

  const backgrounds: [BackgroundKind, string][] = shelf
    ? [["cinematic", "Store art"], ["bench", "Dark"], ["solid", "Colour"]]
    : [["bench", "Dark"], ["solid", "Colour"], ["cinematic", "Picture"]];
  const background = backgrounds.some(([kind]) => kind === spec.background) ? spec.background : backgrounds[0][0];
  const look = group("Background", segmented("Background", backgrounds, background, (kind) => update({ background: kind })));
  if (background === "solid") {
    const color = el("input", "ex-color");
    color.type = "color";
    color.value = spec.color;
    color.setAttribute("aria-label", "Background colour");
    color.addEventListener("input", () => {
      spec.color = color.value;
      changed();
    });
    look.append(row("Colour", color));
  }
  if (background === "cinematic" && !shelf) {
    const choose = el("label", "btn ex-file", spec.picture ? "Change picture..." : "Choose a picture...");
    const file = el("input", "");
    file.type = "file";
    file.accept = "image/png,image/jpeg,image/webp,image/gif";
    file.hidden = true;
    file.addEventListener("change", async () => {
      const picked = file.files?.[0];
      file.value = "";
      if (!picked) return;
      try {
        showStatus(statusEl, "Keeping your picture…");
        spec.picture = await keepPicture(picked);
        showStatus(statusEl, "");
        changed({ options: true });
      } catch (err) {
        showStatus(statusEl, String(err));
      }
    });
    choose.append(file);
    look.append(
      choose,
      slider("Darken", spec.dim ?? PICTURE_DIM, 0, 0.9, 0.05, (dim) => {
        spec.dim = dim;
        changed();
      }),
      slider("Blur", spec.blur ?? PICTURE_BLUR, 0, 24, 1, (blur) => {
        spec.blur = blur;
        changed();
      }),
    );
  }
  if (background === "cinematic" && shelf) {
    look.append(
      slider("Darken", spec.dim ?? shelf.backdropDim, 0, 0.9, 0.05, (dim) => {
        spec.dim = dim;
        changed();
      }),
      slider("Blur", spec.blur ?? shelf.backdropBlur, 0, 24, 1, (blur) => {
        spec.blur = blur;
        changed();
      }),
    );
  }

  const titleDefault = shelf ? shelf.name : "";
  const words = group(
    "Text",
    textInput("Title", spec.title ?? titleDefault, shelf ? shelf.name : "No title", (title) => {
      spec.title = title === titleDefault ? null : title;
      changed();
    }),
    toggle("Achievement count and play time", spec.stats, (stats) => update({ stats }, {}), "Under the title"),
    toggle("Level nameplates", spec.labels, (labels) => update({ labels }, {}), "Trophies and Recent"),
    toggle("Achievement Shelf mark", spec.mark, (mark) => update({ mark }, {})),
  );

  const remove = el("button", "link ex-remove", "Remove from set");
  remove.type = "button";
  remove.disabled = images.length <= 1;
  remove.addEventListener("click", () => removeImage(spec));
  const duplicate = el("button", "link", "Duplicate");
  duplicate.type = "button";
  duplicate.addEventListener("click", () => duplicateImage(spec));
  const actions = el("div", "ex-spec-actions");
  actions.append(duplicate, remove);

  // Layout and text are tuned now and then; they wait behind "More options".
  const more = el("details", "ex-more");
  more.open = moreOpen;
  more.addEventListener("toggle", () => (moreOpen = more.open));
  const summary = el("summary", "ex-more-summary", "More options");
  more.append(summary, group("Layout", ...layout), words);
  optionsEl.replaceChildren(group("Shelf", nameInput, ...content), sizeGroup, look, more, actions);
}

/* ---------------------------------------------------------------- Drawing */

const slotsOf = (items: ShelfItem[]) => items.map((item) => slotElement(item));

/** The trophy and recent levels of the main shelf that `spec` shows. */
function mainLevels(main: Shelf, spec: ImageSpec): { trophies: ShelfItem[][]; recent: ShelfItem[][] } {
  const trophies = main.trophies
    .slice(0, Math.min(spec.trophyLevels ?? main.trophyRows, main.trophyRows))
    .map((level) => level.slice(0, main.perRow));
  const recent: ShelfItem[][] = [];
  const recentCount = Math.min(spec.recentLevels ?? main.rows, main.rows);
  for (let r = 0; r < recentCount; r++) recent.push(main.items.slice(r * main.perRow, (r + 1) * main.perRow));
  return { trophies, recent };
}

/** How many trophies and recent achievements the picture `spec` describes shows, for its card. */
async function countsLine(spec: ImageSpec): Promise<string> {
  const shelf = shelfOf(spec);
  let trophies: number;
  let recent: number | null = null;
  if (shelf) {
    trophies = (await loadView(shelf.id)).levels.reduce((n, level) => n + level.length, 0);
  } else {
    const levels = mainLevels(await loadMainShelf(), spec);
    trophies = levels.trophies.flat().length;
    recent = levels.recent.flat().length;
  }
  const parts = [trophies === 1 ? "1 Trophy" : `${trophies} Trophies`];
  if (recent !== null) parts.push(`${recent} Recent`);
  return parts.join(" · ");
}

/** The figures printed under a picture's title. */
function statsLine(items: ShelfItem[], playtime: number | null): string {
  const parts = [items.length === 1 ? "1 achievement" : `${items.length} achievements`];
  if (items.some((item) => item.platinum)) parts.push("Platinum");
  if (playtime) parts.push(`${formatDuration(playtime)} played`);
  return parts.join("  ·  ");
}

/** The picture `spec` describes, freshly drawn; ready for `renderCanvas` or the preview. */
async function buildFrame(spec: ImageSpec): Promise<HTMLElement> {
  const size = sizeOf(spec);
  const base: Omit<FrameOptions, "background"> = {
    ...size,
    mark: spec.mark,
    labels: spec.labels,
    perRail: spec.perRail,
    columns: spec.columns,
  };
  const solid: FrameBackground = { kind: "solid", color: spec.color };
  const shelf = shelfOf(spec);
  if (!shelf) {
    const main = await loadMainShelf();
    const { trophies, recent } = mainLevels(main, spec);
    const levels: FrameLevel[] = [
      ...trophies.map((level) => ({ trophy: true, slots: slotsOf(level) })),
      ...recent.map((level) => ({ trophy: false, slots: slotsOf(level) })),
    ];
    const shown = [...trophies.flat(), ...recent.flat()];
    let background: FrameBackground = { kind: "bench" };
    if (spec.background === "solid") background = solid;
    else if (spec.background === "cinematic") {
      background = {
        kind: "cinematic",
        image: spec.picture ? await keptBackdrop(spec.picture) : null,
        dim: spec.dim ?? PICTURE_DIM,
        blur: spec.blur ?? PICTURE_BLUR,
      };
    }
    return exportFrame(levels, main.perRow, {
      ...base,
      background,
      title: spec.title || undefined,
      subtitle: spec.title && spec.stats ? statsLine(shown, null) : undefined,
    });
  }
  const view = await loadView(shelf.id);
  const levels: FrameLevel[] = view.levels.map((level) => ({ trophy: true, slots: slotsOf(level) }));
  const title = spec.title ?? shelf.name;
  let background: FrameBackground = { kind: "bench" };
  if (spec.background === "solid") background = solid;
  else if (spec.background === "cinematic") {
    background = {
      kind: "cinematic",
      image: await backdropImage(shelf.backdrop, view.banner),
      dim: spec.dim ?? shelf.backdropDim,
      blur: spec.blur ?? shelf.backdropBlur,
    };
  }
  return exportFrame(levels, shelf.perRow, {
    ...base,
    background,
    title: title || undefined,
    subtitle: title && spec.stats ? statsLine(view.levels.flat(), view.playtime) : undefined,
  });
}

/** Shows `frame` in `stage`, scaled to fit. */
function stageFrame(stage: HTMLElement, frame: HTMLElement, size: { width: number; height: number }) {
  const fit = () => {
    const room = { width: stage.clientWidth - 48, height: stage.clientHeight - 48 };
    const scale = Math.max(0.1, Math.min(room.width / size.width, room.height / size.height));
    holder.style.width = `${size.width * scale}px`;
    holder.style.height = `${size.height * scale}px`;
    frame.style.transform = `scale(${scale})`;
  };
  const holder = el("div", "ex-frame-holder");
  holder.append(frame);
  stage.replaceChildren(holder);
  fit();
  return fit;
}

let previewSeq = 0;
let previewFrame = 0;
let refit: (() => void) | null = null;

function schedulePreview() {
  cancelAnimationFrame(previewFrame);
  previewFrame = requestAnimationFrame(() => void renderPreview());
}

async function renderPreview() {
  const seq = ++previewSeq;
  const spec = selected();
  if (!spec) {
    stageEl.replaceChildren();
    stageSizeEl.textContent = "";
    return;
  }
  try {
    const frame = await buildFrame(spec);
    if (seq !== previewSeq) return;
    const size = sizeOf(spec);
    refit = stageFrame(stageEl, frame, size);
    stageSizeEl.textContent = `${Math.round(size.width * FRAME_SCALE)} × ${Math.round(size.height * FRAME_SCALE)} px`;
  } catch (err) {
    if (seq !== previewSeq) return;
    refit = null;
    stageEl.replaceChildren(el("p", "ex-stage-error", String(err)));
    stageSizeEl.textContent = "";
  }
}

new ResizeObserver(() => refit?.()).observe(stageEl);

/* ---------------------------------------------------------------- Exporting */

async function renderPng(spec: ImageSpec): Promise<string> {
  return pngBase64(await renderCanvas(await buildFrame(spec), FRAME_SCALE));
}

/** How far `.export-backdrop` overhangs the frame on each side (shelf.css), in CSS pixels. */
const BACKDROP_BLEED = 24;

/** The kept GIF behind `spec`, when its backdrop is one; it is exported animated. */
function animatedBackdrop(spec: ImageSpec): string | null {
  if (spec.background !== "cinematic") return null;
  const shelf = shelfOf(spec);
  const name = shelf ? (shelf.backdrop?.kind === "file" ? shelf.backdrop.name : null) : spec.picture;
  return name?.endsWith(".gif") ? name : null;
}

/**
 * The picture `spec` describes, base64: an animated GIF when its backdrop moves, otherwise a
 * PNG. The page draws a GIF's first frame only, so for an animated one it draws everything but
 * the backdrop, and the backend puts each of the backdrop's frames under that.
 */
async function renderExport(spec: ImageSpec, forSteam: boolean): Promise<string> {
  const backdrop = animatedBackdrop(spec);
  if (backdrop) {
    const holder = await buildFrame(spec);
    holder.querySelector(".export-backdrop")?.remove();
    const frame = holder.querySelector<HTMLElement>(".export-frame");
    if (frame) frame.style.background = "transparent";
    const shelf = shelfOf(spec);
    const blur = clamp(spec.blur ?? (shelf ? shelf.backdropBlur : PICTURE_BLUR), 0, 40);
    const animated = await invoke<string | null>("animate_export", {
      overlay: await pngBase64(await renderCanvas(holder, FRAME_SCALE)),
      backdrop,
      blur: blur * FRAME_SCALE,
      bleed: BACKDROP_BLEED * FRAME_SCALE,
      forSteam,
    });
    if (animated) return animated;
  }
  return renderPng(spec);
}

async function renderBlob(spec: ImageSpec): Promise<Blob> {
  const canvas = await renderCanvas(await buildFrame(spec), FRAME_SCALE);
  return new Promise((resolve, reject) =>
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("cannot encode the picture"))), "image/png"),
  );
}

/** Runs one export at a time, with the buttons off meanwhile. */
async function exporting(work: () => Promise<void>) {
  if (busy) return;
  busy = true;
  updateBar();
  try {
    await work();
  } catch (err) {
    console.error("export failed:", err);
    showStatus(statusEl, String(err));
  } finally {
    busy = false;
    updateBar();
  }
}

/** The pictures Save and Post take: the selected one, or all of them. */
const exported = () => (scope === "all" ? images : images.filter((spec) => spec.id === selectedId));

/** The pictures Save and Post take, drawn; animated ones made small enough for Steam when `forSteam`. */
async function exportedImages(
  forSteam: boolean,
  report: (text: string, from: number, to: number) => void = (text) => showStatus(statusEl, text),
): Promise<{ name: string; image: string }[]> {
  const specs = exported();
  const out = [];
  for (const [i, spec] of specs.entries()) {
    // An animation takes a while: each of its frames is drawn and encoded.
    const doing = animatedBackdrop(spec) ? "Animating" : "Drawing";
    report(specs.length > 1 ? `${doing} ${i + 1} of ${specs.length}…` : `${doing}…`, i / specs.length, (i + 1) / specs.length);
    out.push({ name: spec.name.trim() || "Achievement Shelf", image: await renderExport(spec, forSteam) });
  }
  return out;
}

copyEl.addEventListener("click", () => {
  const spec = selected();
  if (!spec || busy) return;
  // The clipboard is written now, while the click still counts as the user's, with the
  // picture to follow once it is drawn.
  const blob = renderBlob(spec);
  void exporting(async () => {
    showStatus(statusEl, "Drawing…");
    await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
    showStatus(statusEl, "Copied. Paste it wherever you're posting it.");
  });
});

saveEl.addEventListener("click", () =>
  void exporting(async () => {
    const images = await exportedImages(false);
    showStatus(statusEl, "Choose where to save…");
    const where = await invoke<string | null>("save_export_images", { images });
    showStatus(statusEl, where ? `Saved to ${where}` : "");
  }),
);

postEl.addEventListener("click", async () => {
  if (busy || postConfirmEl.open) return;
  // Asks first: posted artwork is public on the Steam profile at once, and the upload agrees to
  // Steam's terms for it.
  const count = scope === "all" ? images.length : 1;
  postConfirmOkEl.textContent = count > 1 ? `Post ${count} publicly` : "Post publicly";
  // Only an earlier post's pictures are replaced; a first post replaces nothing.
  const replaces = await invoke<boolean>("steam_community_has_posted").catch(() => false);
  if (busy || postConfirmEl.open) return;
  postConfirmReplaceEl.hidden = !replaces;
  postConfirmEl.returnValue = "";
  postConfirmEl.showModal();
});
// A click on the backdrop, outside the box, cancels.
postConfirmEl.addEventListener("click", (event) => {
  if (event.target === postConfirmEl) postConfirmEl.close("cancel");
});
postConfirmEl.addEventListener("close", () => {
  if (postConfirmEl.returnValue !== "post" || busy) return;
  void exporting(async () => {
    openPostProgress();
    try {
      // Drawing fills the first half of the bar, uploading the second.
      const images = await exportedImages(true, (text, from, to) => postStatus(text, from / 2, to / 2));
      const replacing = !postConfirmReplaceEl.hidden ? ", replacing your last set" : "";
      postStatus("Posting to Steam…", 0.5, 0.5 + 1 / (2 * images.length));
      const urls = await invoke<string[]>("post_images_to_steam", { images });
      const message =
        urls.length === 1
          ? `Posted publicly to your Steam profile's artwork${replacing}. Pick it in an Artwork Showcase to feature it.`
          : `Posted ${urls.length} shelves publicly to your Steam profile's artwork${replacing}. Choose them in your profile's showcases to feature them.`;
      stopPostProgress(true);
      postProgressTitleEl.textContent = "Posted to Steam";
      postProgressCloseEl.textContent = "Done";
      postProgressStatusEl.textContent = message;
      showStatus(statusEl, message);
    } catch (err) {
      stopPostProgress(false);
      postProgressTitleEl.textContent = "Couldn't post to Steam";
      postProgressCloseEl.textContent = "Close";
      postProgressStatusEl.textContent = String(err);
      throw err;
    }
  });
});

/** Shows the posting box, with the walkthrough of what to do in Steam once the upload is done. */
function openPostProgress() {
  postProgressTitleEl.textContent = "Posting to Steam…";
  postProgressCloseEl.textContent = "Hide";
  postProgressStatusEl.textContent = "";
  postProgressBarEl.classList.remove("failed");
  progressShown = 0;
  setPostProgress(0, 0);
  postProgressVideoEl.currentTime = 0;
  postProgressEl.showModal();
  void postProgressVideoEl.play().catch(() => {});
}

/** Says what the post is doing, as the posting box's title and in the bar, and the step's share of the bar (0 to 1). */
function postStatus(text: string, from: number, to: number) {
  showStatus(statusEl, text);
  postProgressTitleEl.textContent = text;
  setPostProgress(from, to);
}

// The bar creeps toward the end of the current step without reaching it, so it keeps moving
// through a long animation or upload, then jumps on when the step really ends.
let progressShown = 0;
let progressTarget = 0;
let progressTimer: number | undefined;

function setPostProgress(from: number, to: number) {
  progressShown = Math.max(progressShown, from);
  progressTarget = to;
  renderPostProgress();
  progressTimer ??= window.setInterval(() => {
    progressShown += (progressTarget - progressShown) * 0.03;
    renderPostProgress();
  }, 100);
}

function stopPostProgress(succeeded: boolean) {
  window.clearInterval(progressTimer);
  progressTimer = undefined;
  if (succeeded) progressShown = 1;
  else postProgressBarEl.classList.add("failed");
  renderPostProgress();
}

function renderPostProgress() {
  postProgressBarEl.style.setProperty("--done", String(progressShown));
  postProgressBarEl.setAttribute("aria-valuenow", String(Math.round(progressShown * 100)));
}

// Hiding the box leaves the post going: the bar still says how it is going.
postProgressEl.addEventListener("close", () => postProgressVideoEl.pause());

listen<[number, number]>("steam-post-progress", ({ payload: [done, total] }) => {
  // Told before each upload starts, so `done - 1` of them are up.
  const text = total > 1 ? `Posting ${done} of ${total} to Steam…` : "Posting to Steam…";
  if (busy) postStatus(text, 0.5 + (done - 1) / (2 * total), 0.5 + done / (2 * total));
});

addMainEl.addEventListener("click", () => addImage(defaults({ kind: "main" }, "My shelf")));
newShelfEl.addEventListener("click", () => void openEditor(null));
for (const button of scopeEl.querySelectorAll<HTMLButtonElement>("button")) {
  button.addEventListener("click", () => {
    scope = button.dataset.scope === "all" ? "all" : "one";
    try {
      localStorage.setItem(SCOPE_KEY, scope);
    } catch {
      // Remembering it is only a convenience.
    }
    updateBar();
  });
}

/* ---------------------------------------------------------------- Game shelf editor */

const gameSearchEl = byId<HTMLInputElement>("game-search");
const gameListEl = byId<HTMLUListElement>("game-list");
const editorStageEl = byId<HTMLDivElement>("editor-stage");
const picksEl = byId<HTMLDivElement>("picks");
const picksHeadingEl = byId<HTMLHeadingElement>("picks-heading");
const shelfNameEl = byId<HTMLInputElement>("shelf-name");
const perRowEl = byId<HTMLOutputElement>("per-row");
const perRowAddEl = byId<HTMLButtonElement>("per-row-add");
const perRowRemoveEl = byId<HTMLButtonElement>("per-row-remove");
const orderEl = byId<HTMLDivElement>("order");
const addLevelEl = byId<HTMLButtonElement>("add-level");
const backdropsEl = byId<HTMLDivElement>("backdrops");
const backdropFileEl = byId<HTMLInputElement>("backdrop-file");
const dimEl = byId<HTMLInputElement>("shelf-dim");
const blurEl = byId<HTMLInputElement>("shelf-blur");
const editorDeleteEl = byId<HTMLButtonElement>("editor-delete");
const editorCancelEl = byId<HTMLButtonElement>("editor-cancel");
const editorSaveEl = byId<HTMLButtonElement>("editor-save");
const editorStatusEl = byId<HTMLParagraphElement>("editor-status");

/** The game shelf's limits; `MIN_PER_ROW`, `MAX_PER_ROW` and `MAX_LEVELS` in settings.rs. */
const MIN_PER_ROW = 3;
const MAX_PER_ROW = 10;
const MAX_LEVELS = 10;

let picker: Promise<PickerData> | null = null;
let games: Game[] = [];
let draft: GameShelf | null = null;
let draftGame: Game | null = null;
/** Whether the user picked the backdrop; until then a new shelf takes the best store art. */
let backdropChosen = false;
let deleteArmed = false;
const iconUrls = new Map<string, Promise<string | null>>();

function iconFor(item: PickerItem): Promise<string | null> {
  const key = keyOf(item);
  let url = iconUrls.get(key);
  if (!url) {
    url = invoke<string | null>("get_icon", { source: item.source, gameId: item.gameId, icon: item.icon }).catch(() => null);
    iconUrls.set(key, url);
  }
  return url;
}

function loadPicker(): Promise<PickerData> {
  picker ??= invoke<PickerData>("get_unlocked");
  picker.catch(() => (picker = null));
  return picker;
}

/** The picker's games, one for each game across its launchers' copies, A to Z. */
function gamesOf(items: PickerItem[]): Game[] {
  const found = new Map<string, Game>();
  for (const item of items) {
    if (item.gameHidden) continue;
    const key = item.group ?? gameKeyOf(item);
    let game = found.get(key);
    if (!game) {
      game = { key, name: item.gameName, copies: [], items: [] };
      found.set(key, game);
    }
    const copy = gameKeyOf(item);
    if (!game.copies.some((c) => c.key === copy)) game.copies.push({ key: copy, source: item.source, gameId: item.gameId });
    game.items.push(item);
  }
  return [...found.values()].sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
}

const draftKeys = () => new Set((draft?.levels ?? []).flat().map(keyOf));
const itemByKey = () => new Map((draftGame?.items ?? []).map((item) => [keyOf(item), item]));

function showView(view: "pictures" | "editor") {
  document.body.dataset.view = view;
  picturesView.hidden = view !== "pictures";
  editorView.hidden = view !== "editor";
}

async function openEditor(shelf: GameShelf | null) {
  showView("editor");
  showStatus(editorStatusEl, "");
  deleteArmed = false;
  editorDeleteEl.textContent = "Delete game shelf";
  editorDeleteEl.classList.remove("armed");
  editorDeleteEl.hidden = !shelf;
  draft = shelf ? structuredClone(shelf) : null;
  draftGame = null;
  backdropChosen = Boolean(shelf);
  gameListEl.replaceChildren(el("li", "muted ex-empty", "Loading your games…"));
  picksEl.replaceChildren();
  editorStageEl.replaceChildren();
  try {
    const data = await loadPicker();
    games = gamesOf(data.items);
  } catch (err) {
    gameListEl.replaceChildren(el("li", "muted ex-empty", String(err)));
    return;
  }
  if (shelf) {
    const game = games.find((g) => g.copies.some((c) => shelf.gameKeys.includes(c.key)));
    if (game) await chooseGame(game, false);
    else showStatus(editorStatusEl, "This game's achievements aren't on this PC any more.");
  }
  renderGames();
  renderEditor();
}

function renderGames() {
  const query = gameSearchEl.value.trim().toLowerCase();
  const shown = games.filter((game) => !query || game.name.toLowerCase().includes(query));
  gameListEl.replaceChildren(
    ...shown.map((game) => {
      const li = el("li", "");
      const button = el("button", "ex-game");
      button.type = "button";
      button.setAttribute("aria-pressed", String(game === draftGame));
      button.append(el("span", "ex-game-name", game.name), el("span", "ex-game-meta muted", String(game.items.length)));
      button.addEventListener("click", () => {
        if (game === draftGame) return;
        void chooseGame(game, true).then(() => {
          renderGames();
          renderEditor();
        });
      });
      li.append(button);
      return li;
    }),
  );
  if (shown.length === 0) gameListEl.append(el("li", "muted ex-empty", games.length ? "No game matches." : "No unlocked achievements yet."));
}

gameSearchEl.addEventListener("input", renderGames);

/** Starts the shelf on `game`; with `fresh`, a new shelf of its rarest few. */
async function chooseGame(game: Game, fresh: boolean) {
  draftGame = game;
  if (fresh || !draft) {
    const keep = draft && draft.id ? { id: draft.id } : { id: "" };
    const rarest = [...game.items].sort((a, b) => (a.rarity ?? 101) - (b.rarity ?? 101)).slice(0, 6);
    draft = {
      ...keep,
      name: game.name,
      gameKeys: game.copies.map((c) => c.key),
      levels: [rarest.map(({ source, gameId, apiName }) => ({ source, gameId, apiName }))],
      perRow: 6,
      backdrop: null,
      backdropDim: 0.35,
      backdropBlur: 0,
    };
    backdropChosen = false;
  } else {
    // Copies of the game that turned up since are added.
    for (const copy of game.copies) if (!draft.gameKeys.includes(copy.key)) draft.gameKeys.push(copy.key);
  }
  renderBackdrops();
}

function renderEditor() {
  const ready = Boolean(draft && draftGame);
  editorSaveEl.disabled = !ready;
  shelfNameEl.disabled = !ready;
  if (!draft || !draftGame) {
    picksHeadingEl.textContent = "Achievements";
    picksEl.replaceChildren(el("p", "muted ex-empty", "Choose a game on the left."));
    orderEl.replaceChildren();
    perRowEl.textContent = "–";
    return;
  }
  if (document.activeElement !== shelfNameEl) shelfNameEl.value = draft.name;
  perRowEl.textContent = String(draft.perRow);
  perRowRemoveEl.disabled = draft.perRow <= MIN_PER_ROW;
  perRowAddEl.disabled = draft.perRow >= MAX_PER_ROW;
  dimEl.value = String(draft.backdropDim);
  blurEl.value = String(draft.backdropBlur);
  for (const input of [dimEl, blurEl]) {
    input.style.setProperty("--fill", `${((Number(input.value) - Number(input.min)) / (Number(input.max) - Number(input.min))) * 100}%`);
  }
  addLevelEl.disabled = draft.levels.length >= MAX_LEVELS;
  renderPicks();
  renderOrder();
  void renderEditorPreview();
}

function renderPicks() {
  if (!draft || !draftGame) return;
  const on = draftKeys();
  picksHeadingEl.textContent = `${draftGame.name}: ${on.size} of ${draftGame.items.length} on the shelf`;
  const sorted = [...draftGame.items].sort((a, b) => (a.rarity ?? 101) - (b.rarity ?? 101));
  picksEl.replaceChildren(
    ...sorted.map((item) => {
      const tile = el("button", on.has(keyOf(item)) ? "ex-pick on" : "ex-pick");
      tile.type = "button";
      tile.setAttribute("aria-pressed", String(on.has(keyOf(item))));
      const icon = el("span", "ex-pick-icon");
      void iconFor(item).then((url) => {
        if (!url) return;
        const img = el("img", "");
        img.src = url;
        img.alt = "";
        icon.append(img);
      });
      const text = el("span", "ex-pick-text");
      text.append(el("span", "ex-pick-title", item.title || item.apiName), gradeLabel(item.rarity, "grade ex-pick-grade"));
      tile.append(icon, text);
      tile.title = item.description;
      tile.addEventListener("click", () => togglePick(item));
      return tile;
    }),
  );
}

function togglePick(item: PickerItem) {
  if (!draft) return;
  const key = keyOf(item);
  const at = draft.levels.findIndex((level) => level.some((k) => keyOf(k) === key));
  if (at >= 0) {
    draft.levels[at] = draft.levels[at].filter((k) => keyOf(k) !== key);
  } else {
    const roomy = draft.levels.find((level) => level.length < draft!.perRow);
    const entry = { source: item.source, gameId: item.gameId, apiName: item.apiName };
    if (roomy) roomy.push(entry);
    else if (draft.levels.length < MAX_LEVELS) draft.levels.push([entry]);
    else return showStatus(editorStatusEl, "This game shelf is full. Fit more achievements on each level, or take some off.");
  }
  showStatus(editorStatusEl, "");
  renderEditor();
}

/** Moves achievements past a rail's length onto the start of the next rail, adding rails as needed. */
function reflow() {
  if (!draft) return;
  for (let i = 0; i < draft.levels.length; i++) {
    const extra = draft.levels[i].splice(draft.perRow);
    if (extra.length === 0) continue;
    if (i + 1 < draft.levels.length) draft.levels[i + 1].unshift(...extra);
    else if (draft.levels.length < MAX_LEVELS) draft.levels.push(extra);
    else {
      draft.levels[i].push(...extra);
      return;
    }
  }
}

perRowAddEl.addEventListener("click", () => {
  if (!draft) return;
  draft.perRow = Math.min(MAX_PER_ROW, draft.perRow + 1);
  renderEditor();
});
perRowRemoveEl.addEventListener("click", () => {
  if (!draft) return;
  draft.perRow = Math.max(MIN_PER_ROW, draft.perRow - 1);
  reflow();
  renderEditor();
});
addLevelEl.addEventListener("click", () => {
  if (!draft || draft.levels.length >= MAX_LEVELS) return;
  draft.levels.push([]);
  renderEditor();
});
shelfNameEl.addEventListener("input", () => {
  if (!draft) return;
  draft.name = shelfNameEl.value;
  void renderEditorPreview();
});

/** The dragged achievement in the order list. */
let dragged: string | null = null;

function renderOrder() {
  if (!draft) return;
  const items = itemByKey();
  orderEl.replaceChildren(
    ...draft.levels.map((level, li) => {
      const rail = el("div", "ex-level");
      rail.dataset.level = String(li);
      const head = el("div", "ex-level-head");
      head.append(el("span", "ex-level-name", `Level ${li + 1}`), el("span", "muted", `${level.length}/${draft!.perRow}`));
      if (level.length === 0) {
        const remove = el("button", "link", "Remove");
        remove.type = "button";
        remove.addEventListener("click", () => {
          draft!.levels.splice(li, 1);
          renderEditor();
        });
        head.append(remove);
      }
      const chips = el("div", "ex-chips");
      for (const key of level) {
        const item = items.get(keyOf(key));
        const chip = el("span", "ex-chip", item ? item.title || item.apiName : key.apiName);
        chip.draggable = true;
        chip.dataset.key = keyOf(key);
        chip.addEventListener("dragstart", (event) => {
          dragged = keyOf(key);
          event.dataTransfer?.setData("text/plain", dragged);
          chip.classList.add("dragging");
        });
        chip.addEventListener("dragend", () => {
          dragged = null;
          chip.classList.remove("dragging");
        });
        chips.append(chip);
      }
      rail.addEventListener("dragover", (event) => {
        if (!dragged) return;
        const full = level.length >= draft!.perRow && !level.some((k) => keyOf(k) === dragged);
        if (full) return;
        event.preventDefault();
        rail.classList.add("drop");
      });
      rail.addEventListener("dragleave", () => rail.classList.remove("drop"));
      rail.addEventListener("drop", (event) => {
        event.preventDefault();
        rail.classList.remove("drop");
        if (!dragged || !draft) return;
        const before = (event.target as Element).closest<HTMLElement>(".ex-chip")?.dataset.key ?? null;
        moveTo(dragged, li, before);
      });
      rail.append(head, chips);
      return rail;
    }),
  );
}

/** Moves the achievement `key` onto rail `level`, before `before` or at the end. */
function moveTo(key: string, level: number, before: string | null) {
  if (!draft || key === before) return;
  let moving: TrophyKey | undefined;
  for (const rail of draft.levels) {
    const at = rail.findIndex((k) => keyOf(k) === key);
    if (at >= 0) moving = rail.splice(at, 1)[0];
  }
  if (!moving) return;
  const target = draft.levels[level];
  const at = before ? target.findIndex((k) => keyOf(k) === before) : -1;
  target.splice(at >= 0 ? at : target.length, 0, moving);
  renderEditor();
}

/** The backdrops to choose from: the banner, the store art, and a chosen picture. */
async function renderBackdrops() {
  backdropsEl.replaceChildren();
  const game = draftGame;
  if (!game || !draft) return;
  const data = await loadPicker();
  const marks = () => backdropsEl.querySelectorAll<HTMLButtonElement>(".ex-backdrop").forEach((b) => b.dispatchEvent(new Event("mark")));
  const tile = (label: string, backdrop: Backdrop, image: Promise<string | null>) => {
    const button = el("button", "ex-backdrop");
    button.type = "button";
    button.setAttribute("role", "radio");
    button.setAttribute("aria-label", label);
    button.title = label;
    const same = (a: Backdrop | null, b: Backdrop) => JSON.stringify(a ?? { kind: "banner" }) === JSON.stringify(b);
    const mark = () => button.setAttribute("aria-checked", String(Boolean(draft) && same(draft!.backdrop, backdrop)));
    mark();
    button.addEventListener("click", () => {
      if (!draft) return;
      draft.backdrop = backdrop.kind === "banner" ? null : backdrop;
      backdropChosen = true;
      marks();
      void renderEditorPreview();
    });
    button.addEventListener("mark", mark);
    backdropsEl.append(button);
    void image.then((url) => {
      if (!url) {
        button.remove();
        return;
      }
      const img = el("img", "");
      img.src = url;
      img.alt = "";
      button.append(img);
    });
  };
  const banner = (async () => {
    for (const copy of game.copies) {
      const url = await invoke<string | null>("get_banner", { source: copy.source, gameId: copy.gameId, cover: data.covers[copy.key] ?? null }).catch(
        () => null,
      );
      if (url) return url;
    }
    return null;
  })();
  tile("The game's banner", { kind: "banner" }, banner);
  if (draft.backdrop?.kind === "file") tile("Your picture", draft.backdrop, keptBackdrop(draft.backdrop.name));
  const steamCopy = game.copies.find((c) => c.source === "steam" || c.source === "rockstar");
  if (steamCopy) {
    const art = await invoke<StoreArt[]>("get_store_art", { source: steamCopy.source, gameId: steamCopy.gameId }).catch(() => []);
    if (draftGame !== game) return;
    const names = { hero: "Library art", background: "Store page background", screenshot: "Screenshot" };
    // Thumbnails are smaller copies where the store has them; the full picture is drawn once chosen.
    const thumbs = art.map((a) => {
      const thumb = storeImage(a.thumb);
      tile(names[a.kind] ?? "Store art", { kind: "store", url: a.url }, thumb);
      return thumb;
    });
    // A new shelf starts on the first store picture there is, the library art when it has some.
    for (const [i, thumb] of thumbs.entries()) {
      if (!(await thumb)) continue;
      if (!backdropChosen && draft && draftGame === game && draft.backdrop === null) {
        draft.backdrop = { kind: "store", url: art[i].url };
        backdropChosen = true;
        marks();
        void renderEditorPreview();
      }
      break;
    }
  }
}

backdropFileEl.addEventListener("change", async () => {
  const file = backdropFileEl.files?.[0];
  backdropFileEl.value = "";
  if (!file || !draft) return;
  try {
    showStatus(editorStatusEl, "Keeping your picture…");
    const name = await keepPicture(file);
    draft.backdrop = { kind: "file", name };
    backdropChosen = true;
    showStatus(editorStatusEl, "");
    await renderBackdrops();
    void renderEditorPreview();
  } catch (err) {
    showStatus(editorStatusEl, String(err));
  }
});

for (const [input, key] of [
  [dimEl, "backdropDim"],
  [blurEl, "backdropBlur"],
] as const) {
  input.addEventListener("input", () => {
    if (!draft) return;
    draft[key] = Number(input.value);
    input.style.setProperty("--fill", `${((Number(input.value) - Number(input.min)) / (Number(input.max) - Number(input.min))) * 100}%`);
    void renderEditorPreview();
  });
}

let editorSeq = 0;
let editorRefit: (() => void) | null = null;

/** The draft shelf drawn as its exported picture: Steam's Featured Artwork, in front of its art. */
async function renderEditorPreview() {
  const seq = ++editorSeq;
  if (!draft || !draftGame) return;
  const items = itemByKey();
  const levels = await Promise.all(
    draft.levels.map(async (level) =>
      Promise.all(
        level.flatMap((key) => {
          const item = items.get(keyOf(key));
          return item ? [iconFor(item).then((iconUrl): ShelfItem => ({ ...item, iconUrl }))] : [];
        }),
      ),
    ),
  );
  const data = await loadPicker();
  let banner: string | null = null;
  for (const copy of draftGame.copies) {
    banner = await cachedImage(`banner:${copy.key}`, () =>
      invoke<string | null>("get_banner", { source: copy.source, gameId: copy.gameId, cover: data.covers[copy.key] ?? null }),
    );
    if (banner) break;
  }
  const image = await backdropImage(draft.backdrop, banner);
  if (seq !== editorSeq || !draft) return;
  const playtime = draftGame.copies.reduce((sum, c) => sum + (data.playtimes[c.key] ?? 0), 0);
  const size = { width: 630, height: 354 };
  const frame = exportFrame(
    levels.map((level) => ({ trophy: true, slots: slotsOf(level) })),
    draft.perRow,
    {
      ...size,
      background: { kind: "cinematic", image, dim: draft.backdropDim, blur: draft.backdropBlur },
      mark: true,
      labels: false,
      title: draft.name.trim() || undefined,
      subtitle: draft.name.trim() ? statsLine(levels.flat(), playtime || null) : undefined,
    },
  );
  editorRefit = stageFrame(editorStageEl, frame, size);
}

new ResizeObserver(() => editorRefit?.()).observe(editorStageEl);

editorCancelEl.addEventListener("click", () => {
  draft = null;
  draftGame = null;
  showView("pictures");
});

editorSaveEl.addEventListener("click", async () => {
  if (!draft) return;
  editorSaveEl.disabled = true;
  try {
    const isNew = !draft.id;
    const saved = await invoke<GameShelf>("save_game_shelf", { shelf: draft });
    const at = gameShelves.findIndex((s) => s.id === saved.id);
    if (at >= 0) gameShelves[at] = saved;
    else gameShelves.push(saved);
    views.delete(saved.id);
    draft = null;
    draftGame = null;
    showView("pictures");
    if (isNew) addImage(defaults({ kind: "game", shelfId: saved.id }, saved.name));
    else changed({ list: true, options: true });
    showStatus(statusEl, `Saved “${saved.name}”. It's kept on this PC for next time.`);
  } catch (err) {
    showStatus(editorStatusEl, String(err));
  } finally {
    editorSaveEl.disabled = false;
  }
});

editorDeleteEl.addEventListener("click", async () => {
  if (!draft?.id) return;
  // Asks for a second click rather than a dialog, as settings' reset does.
  if (!deleteArmed) {
    deleteArmed = true;
    editorDeleteEl.textContent = "Click again to delete";
    editorDeleteEl.classList.add("armed");
    return;
  }
  const id = draft.id;
  draft = null;
  draftGame = null;
  showView("pictures");
  await deleteShelf(id);
});


/* ---------------------------------------------------------------- Start */

// The shelf changed (new unlocks, trophies moved): pictures of it are drawn afresh.
listen("achievements-updated", () => {
  mainShelf = null;
  views.clear();
  picker = null;
  if (document.body.dataset.view === "pictures") {
    schedulePreview();
    renderList();
    void renderOptions();
  }
});

async function start() {
  gameShelves = await invoke<GameShelf[]>("list_game_shelves").catch(() => []);
  restoreSet();
  changed({ list: true, options: true });
}

uiScaleControls();
void start();
