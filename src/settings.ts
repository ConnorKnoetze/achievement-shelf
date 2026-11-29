import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface SettingsView {
  rows: number;
  trophyRows: number;
  maxLevels: number;
  perRow: number;
  minPerRow: number;
  maxPerRow: number;
  display: string;
  displays: { name: string; label: string }[];
  scale: number;
  minScale: number;
  maxScale: number;
  scaleIsDefault: boolean;
  canAddRow: boolean;
  canRemoveRecentRow: boolean;
  canRemoveTrophyRow: boolean;
  onTop: boolean;
  autostart: boolean;
  theme: Theme;
}

/** A hidden game, listed only after Windows Hello. */
interface HiddenGame {
  key: string;
  name: string;
}

type Theme = "dark" | "light" | "system";

const byId = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const totalEl = byId<HTMLSpanElement>("levels-total");
const trophyRowsEl = byId<HTMLOutputElement>("trophy-rows");
const recentRowsEl = byId<HTMLOutputElement>("recent-rows");
const trophyAddEl = byId<HTMLButtonElement>("trophy-add");
const trophyRemoveEl = byId<HTMLButtonElement>("trophy-remove");
const recentAddEl = byId<HTMLButtonElement>("recent-add");
const recentRemoveEl = byId<HTMLButtonElement>("recent-remove");
const perRowEl = byId<HTMLOutputElement>("per-row");
const perRowHintEl = byId<HTMLSpanElement>("per-row-hint");
const perRowAddEl = byId<HTMLButtonElement>("per-row-add");
const perRowRemoveEl = byId<HTMLButtonElement>("per-row-remove");
const displayEl = byId<HTMLSelectElement>("display");
const scaleEl = byId<HTMLInputElement>("scale");
const scaleValueEl = byId<HTMLOutputElement>("scale-value");
const scaleResetEl = byId<HTMLButtonElement>("scale-reset");
const onTopEl = byId<HTMLInputElement>("on-top");
const autostartEl = byId<HTMLInputElement>("autostart");
const themeSystemEl = byId<HTMLInputElement>("theme-system");
const themeLightEl = byId<HTMLInputElement>("theme-light");
/** The theme this window is showing, which with "system" is the Windows theme. */
const lightScheme = window.matchMedia("(prefers-color-scheme: light)");
const statusEl = byId<HTMLParagraphElement>("status");
const diagramEl = byId<HTMLDivElement>("levels-diagram");
const versionEl = byId<HTMLSpanElement>("version");
const resetEl = byId<HTMLButtonElement>("reset");
const hiddenBodyEl = byId<HTMLDivElement>("hidden-body");
const hiddenHintEl = byId<HTMLSpanElement>("hidden-hint");
const hiddenRevealEl = byId<HTMLButtonElement>("hidden-reveal");
const retroSignedInEl = byId<HTMLDivElement>("retro-signed-in");
const retroUserEl = byId<HTMLSpanElement>("retro-user");
const retroDisconnectEl = byId<HTMLButtonElement>("retro-disconnect");
const retroFormEl = byId<HTMLFormElement>("retro-form");
const retroUsernameEl = byId<HTMLInputElement>("retro-username");
const retroKeyEl = byId<HTMLInputElement>("retro-key");
const retroConnectEl = byId<HTMLButtonElement>("retro-connect");
const retroKeyPageEl = byId<HTMLButtonElement>("retro-key-page");
const xboxSignedInEl = byId<HTMLDivElement>("xbox-signed-in");
const xboxUserEl = byId<HTMLSpanElement>("xbox-user");
const xboxDisconnectEl = byId<HTMLButtonElement>("xbox-disconnect");
const xboxSignedOutEl = byId<HTMLDivElement>("xbox-signed-out");
const xboxHintEl = byId<HTMLSpanElement>("xbox-hint");
const xboxConnectEl = byId<HTMLButtonElement>("xbox-connect");
const epicSignedInEl = byId<HTMLDivElement>("epic-signed-in");
const epicUserEl = byId<HTMLSpanElement>("epic-user");
const epicDisconnectEl = byId<HTMLButtonElement>("epic-disconnect");
const epicSignedOutEl = byId<HTMLDivElement>("epic-signed-out");
const epicHintEl = byId<HTMLSpanElement>("epic-hint");
const epicConnectEl = byId<HTMLButtonElement>("epic-connect");
const psnSignedInEl = byId<HTMLDivElement>("psn-signed-in");
const psnUserEl = byId<HTMLSpanElement>("psn-user");
const psnDisconnectEl = byId<HTMLButtonElement>("psn-disconnect");
const psnSignedOutEl = byId<HTMLDivElement>("psn-signed-out");
const psnHintEl = byId<HTMLSpanElement>("psn-hint");
const psnConnectEl = byId<HTMLButtonElement>("psn-connect");
const rockstarSignedInEl = byId<HTMLDivElement>("rockstar-signed-in");
const rockstarUserEl = byId<HTMLSpanElement>("rockstar-user");
const rockstarNotKeptEl = byId<HTMLSpanElement>("rockstar-not-kept");
const rockstarDisconnectEl = byId<HTMLButtonElement>("rockstar-disconnect");
const rockstarSignedOutEl = byId<HTMLDivElement>("rockstar-signed-out");
const rockstarHintEl = byId<HTMLSpanElement>("rockstar-hint");
const rockstarConnectEl = byId<HTMLButtonElement>("rockstar-connect");

/** Levels drawn last time, so an added level can drop into place. */
let drawn: { trophy: number; recent: number; perRow: number } | null = null;

let statusTimer: number | undefined;

/** The hidden games while Windows Hello's verification lasts, or null while they are out of sight. */
let hiddenGames: HiddenGame[] | null = null;
let hiddenLockTimer: number | undefined;
/** The backend lets hidden games be shown again for five minutes after Windows Hello. */
const HIDDEN_UNLOCK_MS = 5 * 60 * 1000;

/** Whether the scale slider is held down. */
let draggingScale = false;
/** Whether a resize is on its way to the shelf, and the newest scale to send after it. */
let sendingScale = false;
let queuedScale: number | null = null;

function showStatus(text: string) {
  statusEl.textContent = text;
  statusEl.hidden = false;
  window.clearTimeout(statusTimer);
  statusTimer = window.setTimeout(() => (statusEl.hidden = true), 5000);
}

function showScale(scale: number) {
  scaleValueEl.textContent = `${Math.round(scale * 100)}%`;
  const min = Number(scaleEl.min);
  const max = Number(scaleEl.max);
  const fill = max > min ? ((scale - min) / (max - min)) * 100 : 0;
  scaleEl.style.setProperty("--fill", `${fill}%`);
}

function level(trophy: boolean, isNew: boolean, perRow: number): HTMLElement {
  const row = document.createElement("div");
  row.className = `dlevel${trophy ? " trophy" : ""}${isNew ? " new" : ""}`;
  const slabs = document.createElement("div");
  slabs.className = "dslabs";
  for (let i = 0; i < perRow; i++) {
    const slab = document.createElement("span");
    slab.className = "dslab acrylic";
    slabs.append(slab);
  }
  const rail = document.createElement("div");
  rail.className = "drail";
  row.append(slabs, rail);
  return row;
}

/** Draws the shelf's levels as the shelf stacks them: trophy rails above recent rails. */
function drawLevels(trophy: number, recent: number, perRow: number) {
  const before = drawn;
  drawn = { trophy, recent, perRow };
  if (before && before.trophy === trophy && before.recent === recent && before.perRow === perRow) return;
  const rows: HTMLElement[] = [];
  // A new trophy level appears at the bottom of the trophy rails, a new recent level at the top of the recents.
  for (let i = 0; i < trophy; i++) rows.push(level(true, !!before && i >= before.trophy, perRow));
  for (let i = 0; i < recent; i++) rows.push(level(false, !!before && recent > before.recent && i === 0, perRow));
  diagramEl.replaceChildren(...rows);
}

function render(view: SettingsView) {
  const main = new Option("Main display", "");
  displayEl.replaceChildren(main, ...view.displays.map((d) => new Option(d.label, d.name)));
  displayEl.value = view.display;
  scaleEl.min = String(view.minScale);
  scaleEl.max = String(view.maxScale);
  // While dragging, the thumb stays under the pointer rather than jumping back to a value the
  // shelf has only just caught up to.
  if (!draggingScale) {
    scaleEl.value = String(view.scale);
    showScale(view.scale);
  }
  scaleResetEl.disabled = view.scaleIsDefault;
  trophyRowsEl.value = String(view.trophyRows);
  recentRowsEl.value = String(view.rows);
  totalEl.textContent = `${view.rows + view.trophyRows} / ${view.maxLevels}`;
  perRowEl.value = String(view.perRow);
  perRowHintEl.textContent = `Achievements on each level, from ${view.minPerRow} to ${view.maxPerRow}.`;
  drawLevels(view.trophyRows, view.rows, view.perRow);
  trophyAddEl.disabled = !view.canAddRow;
  recentAddEl.disabled = !view.canAddRow;
  trophyRemoveEl.disabled = !view.canRemoveTrophyRow;
  recentRemoveEl.disabled = !view.canRemoveRecentRow;
  perRowAddEl.disabled = view.perRow >= view.maxPerRow;
  perRowRemoveEl.disabled = view.perRow <= view.minPerRow;
  onTopEl.checked = view.onTop;
  autostartEl.checked = view.autostart;
  showTheme(view.theme);
}

/**
 * The hidden games section. Until Windows Hello verifies the user it looks the same whether or
 * not any game is hidden; after, it lists them.
 */
function drawHidden() {
  for (const row of hiddenBodyEl.querySelectorAll(".hidden-game")) row.remove();
  if (!hiddenGames) {
    hiddenHintEl.textContent = "Games you hid in the trophy picker. Seeing them asks for your Windows PIN, face or fingerprint.";
  } else if (hiddenGames.length) {
    hiddenHintEl.textContent = "Show a game to put it back in the trophy picker.";
  } else {
    hiddenHintEl.textContent = "No games are hidden. Open a game in the trophy picker and choose Hide game to leave it out.";
  }
  hiddenRevealEl.textContent = hiddenGames ? "Hide list" : "Show hidden games";
  for (const game of hiddenGames ?? []) {
    const row = document.createElement("div");
    row.className = "setting hidden-game";
    const label = document.createElement("span");
    label.className = "setting-text setting-label";
    label.textContent = game.name;
    const show = document.createElement("button");
    show.className = "btn";
    show.type = "button";
    show.textContent = "Show in picker";
    show.setAttribute("aria-label", `Show ${game.name} in the trophy picker`);
    show.addEventListener("click", async () => {
      show.disabled = true;
      try {
        hiddenGames = await invoke<HiddenGame[]>("show_hidden_game", { gameKey: game.key });
        drawHidden();
        showStatus(`${game.name} is back in the trophy picker.`);
      } catch (err) {
        // The verification ran out: the list goes out of sight until verified again.
        lockHidden();
        showStatus(String(err));
      }
    });
    row.append(label, show);
    hiddenBodyEl.append(row);
  }
}

/** Puts the hidden games out of sight, here and in the backend. */
function lockHidden() {
  window.clearTimeout(hiddenLockTimer);
  if (hiddenGames) void invoke("lock_hidden_games").catch(() => {});
  hiddenGames = null;
  drawHidden();
}

hiddenRevealEl.addEventListener("click", async () => {
  if (hiddenGames) return lockHidden();
  hiddenRevealEl.disabled = true;
  try {
    hiddenGames = await invoke<HiddenGame[]>("hidden_games");
    window.clearTimeout(hiddenLockTimer);
    hiddenLockTimer = window.setTimeout(lockHidden, HIDDEN_UNLOCK_MS);
    drawHidden();
  } catch (err) {
    if (String(err) !== "Windows Hello was cancelled.") showStatus(String(err));
  } finally {
    hiddenRevealEl.disabled = false;
  }
});

/** While matching Windows, the light switch shows the Windows theme and can't be changed. */
function showTheme(theme: Theme) {
  themeSystemEl.checked = theme === "system";
  themeLightEl.disabled = theme === "system";
  themeLightEl.checked = theme === "system" ? lightScheme.matches : theme === "light";
}

async function call(command: string, args: Record<string, unknown>) {
  try {
    render(await invoke<SettingsView>(command, args));
  } catch (err) {
    showStatus(String(err));
    // Puts the controls back to the real settings after a failed change.
    render(await invoke<SettingsView>("get_settings"));
  }
}

const changeRows = (trophy: boolean, add: boolean) => () => void call("change_shelf_rows", { trophy, add });
trophyAddEl.addEventListener("click", changeRows(true, true));
trophyRemoveEl.addEventListener("click", changeRows(true, false));
recentAddEl.addEventListener("click", changeRows(false, true));
recentRemoveEl.addEventListener("click", changeRows(false, false));
const changePerRow = (add: boolean) => () => void call("change_shelf_per_row", { add });
perRowAddEl.addEventListener("click", changePerRow(true));
perRowRemoveEl.addEventListener("click", changePerRow(false));
displayEl.addEventListener("change", () => void call("set_shelf_display", { name: displayEl.value }));
/** Resizes the shelf, one resize at a time; scales picked meanwhile collapse to the newest. */
async function sendScale(scale: number) {
  if (sendingScale) {
    queuedScale = scale;
    return;
  }
  sendingScale = true;
  try {
    await call("set_shelf_scale", { scale });
  } finally {
    sendingScale = false;
    if (queuedScale !== null) {
      const next = queuedScale;
      queuedScale = null;
      void sendScale(next);
    }
  }
}

// The shelf resizes as the slider moves, by drag or keyboard.
scaleEl.addEventListener("input", () => {
  showScale(scaleEl.valueAsNumber);
  void sendScale(scaleEl.valueAsNumber);
});
scaleEl.addEventListener("pointerdown", () => (draggingScale = true));
scaleResetEl.addEventListener("click", () => void call("reset_shelf_scale", {}));
for (const type of ["pointerup", "pointercancel"]) {
  window.addEventListener(type, () => (draggingScale = false));
}
onTopEl.addEventListener("change", () => void call("set_keep_on_top", { value: onTopEl.checked }));
autostartEl.addEventListener("change", () => void call("set_start_with_windows", { value: autostartEl.checked }));
// Turning off "Match Windows" keeps the theme on screen, so nothing flips.
const pickedTheme = (): Theme => (themeLightEl.checked ? "light" : "dark");
themeSystemEl.addEventListener("change", () =>
  void call("set_app_theme", { theme: themeSystemEl.checked ? "system" : pickedTheme() }),
);
themeLightEl.addEventListener("change", () => void call("set_app_theme", { theme: pickedTheme() }));
lightScheme.addEventListener("change", () => {
  if (themeSystemEl.checked) themeLightEl.checked = lightScheme.matches;
});

// Resetting takes a second click within a few seconds, so a stray click changes nothing.
const RESET_ARMED_FOR = 4000;
let resetTimer: number | undefined;
function disarmReset() {
  window.clearTimeout(resetTimer);
  resetTimer = undefined;
  resetEl.textContent = "Reset";
  resetEl.classList.remove("reset-armed");
}
resetEl.addEventListener("click", () => {
  if (resetTimer === undefined) {
    resetEl.textContent = "Confirm";
    resetEl.classList.add("reset-armed");
    resetTimer = window.setTimeout(disarmReset, RESET_ARMED_FOR);
    return;
  }
  disarmReset();
  void call("reset_settings", {});
});

/** Shows the RetroAchievements account, or the form to sign in when there is none. */
function showRetro(username: string | null) {
  retroSignedInEl.hidden = !username;
  retroFormEl.hidden = !!username;
  retroUserEl.textContent = username ?? "";
}

retroFormEl.addEventListener("submit", async (event) => {
  event.preventDefault();
  retroConnectEl.disabled = true;
  retroConnectEl.textContent = "Signing in…";
  try {
    const username = await invoke<string>("retro_connect", {
      username: retroUsernameEl.value,
      apiKey: retroKeyEl.value,
    });
    retroKeyEl.value = "";
    showRetro(username);
  } catch (err) {
    showStatus(String(err));
  } finally {
    retroConnectEl.disabled = false;
    retroConnectEl.textContent = "Sign in";
  }
});
retroKeyPageEl.addEventListener("click", () => {
  invoke("retro_open_key_page").catch((err) => showStatus(String(err)));
});
retroDisconnectEl.addEventListener("click", async () => {
  await invoke("retro_disconnect").catch((err) => showStatus(String(err)));
  showRetro(null);
});
invoke<string | null>("retro_account")
  .then(showRetro)
  .catch(() => showRetro(null));

/** Shows the Xbox account, or the button to sign in. Builds that can't sign in show neither. */
function showXbox(available: boolean, gamertag: string | null) {
  xboxSignedInEl.hidden = !available || !gamertag;
  xboxSignedOutEl.hidden = !available || !!gamertag;
  xboxUserEl.textContent = gamertag ?? "";
}

const XBOX_HINT = xboxHintEl.textContent ?? "";
/** Whether a sign-in is waiting for the browser; the button then cancels it. */
let xboxWaiting = false;
xboxConnectEl.addEventListener("click", async () => {
  if (xboxWaiting) {
    void invoke("xbox_cancel");
    return;
  }
  xboxWaiting = true;
  xboxConnectEl.textContent = "Cancel";
  xboxHintEl.textContent = "Finish signing in in your browser.";
  try {
    showXbox(true, await invoke<string>("xbox_connect"));
  } catch (err) {
    if (String(err) !== "Sign-in cancelled.") showStatus(String(err));
  } finally {
    xboxWaiting = false;
    xboxConnectEl.textContent = "Sign in";
    xboxHintEl.textContent = XBOX_HINT;
  }
});
xboxDisconnectEl.addEventListener("click", async () => {
  await invoke("xbox_disconnect").catch((err) => showStatus(String(err)));
  showXbox(true, null);
});
invoke<{ available: boolean; gamertag: string | null }>("xbox_account")
  .then((account) => showXbox(account.available, account.gamertag))
  .catch(() => showXbox(false, null));

/** Shows the Epic account, or the button to sign in when there is none. */
function showEpic(name: string | null) {
  epicSignedInEl.hidden = !name;
  epicSignedOutEl.hidden = !!name;
  epicUserEl.textContent = name ?? "";
}

const EPIC_HINT = epicHintEl.textContent ?? "";
/** Whether a sign-in window is open; the button then closes it. */
let epicWaiting = false;
epicConnectEl.addEventListener("click", async () => {
  if (epicWaiting) {
    void invoke("epic_cancel");
    return;
  }
  epicWaiting = true;
  epicConnectEl.textContent = "Cancel";
  epicHintEl.textContent = "Sign in to Epic Games in the window that opened.";
  try {
    showEpic(await invoke<string>("epic_connect"));
  } catch (err) {
    if (String(err) !== "Sign-in cancelled.") showStatus(String(err));
  } finally {
    epicWaiting = false;
    epicConnectEl.textContent = "Sign in";
    epicHintEl.textContent = EPIC_HINT;
  }
});
epicDisconnectEl.addEventListener("click", async () => {
  await invoke("epic_disconnect").catch((err) => showStatus(String(err)));
  showEpic(null);
});
invoke<string | null>("epic_account")
  .then(showEpic)
  .catch(() => showEpic(null));

/** Shows the PlayStation account, or the button to sign in when there is none. */
function showPsn(name: string | null) {
  psnSignedInEl.hidden = !name;
  psnSignedOutEl.hidden = !!name;
  psnUserEl.textContent = name ?? "";
}

const PSN_HINT = psnHintEl.textContent ?? "";
/** Whether a sign-in window is open; the button then closes it. */
let psnWaiting = false;
psnConnectEl.addEventListener("click", async () => {
  if (psnWaiting) {
    void invoke("psn_cancel");
    return;
  }
  psnWaiting = true;
  psnConnectEl.textContent = "Cancel";
  psnHintEl.textContent = "Sign in to PlayStation in the window that opened.";
  try {
    showPsn(await invoke<string>("psn_connect"));
  } catch (err) {
    if (String(err) !== "Sign-in cancelled.") showStatus(String(err));
  } finally {
    psnWaiting = false;
    psnConnectEl.textContent = "Sign in";
    psnHintEl.textContent = PSN_HINT;
  }
});
psnDisconnectEl.addEventListener("click", async () => {
  await invoke("psn_disconnect").catch((err) => showStatus(String(err)));
  showPsn(null);
});
invoke<string | null>("psn_account")
  .then(showPsn)
  .catch(() => showPsn(null));

/** The signed-in Rockstar Games account, as `rockstar_account` and `rockstar_connect` return it. */
interface RockstarAccount {
  nickname: string;
  /** Whether "Keep me signed in" was chosen; without it the sign-in ends on restart. */
  keepSignedIn: boolean;
}

/** Shows the Rockstar Games account, or the button to sign in when there is none. */
function showRockstar(account: RockstarAccount | null) {
  rockstarSignedInEl.hidden = !account;
  rockstarSignedOutEl.hidden = !!account;
  rockstarUserEl.textContent = account?.nickname ?? "";
  rockstarNotKeptEl.hidden = !account || account.keepSignedIn;
}

const ROCKSTAR_HINT = rockstarHintEl.textContent ?? "";
/** Whether a sign-in window is open; the button then closes it. */
let rockstarWaiting = false;
rockstarConnectEl.addEventListener("click", async () => {
  if (rockstarWaiting) {
    void invoke("rockstar_cancel");
    return;
  }
  rockstarWaiting = true;
  rockstarConnectEl.textContent = "Cancel";
  rockstarHintEl.textContent = 'Sign in in the Social Club window that opened, with "Keep me signed in" chosen.';
  try {
    showRockstar(await invoke<RockstarAccount>("rockstar_connect"));
  } catch (err) {
    if (String(err) !== "Sign-in cancelled.") showStatus(String(err));
  } finally {
    rockstarWaiting = false;
    rockstarConnectEl.textContent = "Sign in";
    rockstarHintEl.textContent = ROCKSTAR_HINT;
  }
});
rockstarDisconnectEl.addEventListener("click", async () => {
  await invoke("rockstar_disconnect").catch((err) => showStatus(String(err)));
  showRockstar(null);
});
invoke<RockstarAccount | null>("rockstar_account")
  .then(showRockstar)
  .catch(() => showRockstar(null));

drawHidden();
// A game hidden in the picker meanwhile isn't in the list, so it goes out of sight until verified again.
listen("hidden-games-locked", () => {
  window.clearTimeout(hiddenLockTimer);
  hiddenGames = null;
  drawHidden();
});
// Changes made from the tray menu.
listen<SettingsView>("settings-changed", (event) => render(event.payload));
invoke<SettingsView>("get_settings").then(render).catch((err) => showStatus(String(err)));
getVersion()
  .then((version) => (versionEl.textContent = `v${version}`))
  .catch(() => versionEl.parentElement?.remove());
