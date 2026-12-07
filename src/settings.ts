import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { slidingSeg } from "./seg";
import { uiScaleControls } from "./uiscale";

/** The part of `get_settings`' view this window shows; the shelf's levels are the picker's. */
interface SettingsView {
  display: string;
  displays: { name: string; label: string }[];
  scale: number;
  minScale: number;
  maxScale: number;
  scaleIsDefault: boolean;
  onTop: boolean;
  autostart: boolean;
  discordOn: boolean;
  discord: DiscordStatus;
  discordChoice: DiscordChoice | null;
  slideSecs: number;
  minSlideSecs: number;
  maxSlideSecs: number;
  discordRecentOverride: boolean;
  discordRecentMins: number;
  /** The times `discordRecentMins` can be, in minutes. */
  recentMins: number[];
  theme: Theme;
  uiScale: number;
  minUiScale: number;
  maxUiScale: number;
}

type Theme = "dark" | "light" | "system";
type DiscordStatus = "latest" | "chosen" | "slideshow";

interface DiscordChoice {
  key: { source: string; gameId: string; apiName: string };
  title: string;
  gameName: string;
  icon: string;
}

const byId = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;

const trophyOpenEl = byId<HTMLButtonElement>("trophy-open");
const displayEl = byId<HTMLSelectElement>("display");
const scaleEl = byId<HTMLInputElement>("scale");
const scaleValueEl = byId<HTMLOutputElement>("scale-value");
const scaleResetEl = byId<HTMLButtonElement>("scale-reset");
const onTopEl = byId<HTMLInputElement>("on-top");
const autostartEl = byId<HTMLInputElement>("autostart");
const discordOnEl = byId<HTMLInputElement>("discord-on");
const discordModeRowEl = byId<HTMLDivElement>("discord-mode-row");
const discordStatusEl = byId<HTMLDivElement>("discord-status");
const discordChoiceEl = byId<HTMLSpanElement>("discord-choice");
const discordChoiceIconEl = byId<HTMLSpanElement>("discord-choice-icon");
const discordModeEl = byId<HTMLSpanElement>("discord-mode");
const discordChoiceRowEl = byId<HTMLDivElement>("discord-choice-row");
const discordSlideRowEl = byId<HTMLDivElement>("discord-slide-row");
const discordSlideEl = byId<HTMLInputElement>("discord-slide");
const discordSlideValueEl = byId<HTMLOutputElement>("discord-slide-value");
const discordRecentRowEl = byId<HTMLDivElement>("discord-recent-row");
const discordRecentOverrideEl = byId<HTMLInputElement>("discord-recent-override");
const discordRecentMinsEl = byId<HTMLSelectElement>("discord-recent-mins");

/** What each Discord status choice does, shown under the choices. */
const DISCORD_MODES: Record<DiscordStatus, string> = {
  latest: "Your latest unlock, leaving out hidden games.",
  chosen: "The one achievement you choose.",
  slideshow: "Each trophy on your shelf in turn.",
};
const discordChooseEl = byId<HTMLButtonElement>("discord-choose");
const themeEl = byId<HTMLDivElement>("theme");
const uiScaleEl = byId<HTMLInputElement>("ui-scale");
const uiScaleValueEl = byId<HTMLOutputElement>("ui-scale-value");
const uiScaleResetEl = byId<HTMLButtonElement>("ui-scale-reset");
const statusEl = byId<HTMLParagraphElement>("status");
const versionEl = byId<HTMLSpanElement>("version");
const updateEl = byId<HTMLButtonElement>("update");
const resetEl = byId<HTMLButtonElement>("reset");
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

let statusTimer: number | undefined;

/** Whether the scale slider is held down. */
let draggingScale = false;
/** Whether the UI size slider is held down. */
let draggingUiScale = false;
let draggingSlide = false;
/** Whether a resize is on its way to the shelf, and the newest scale to send after it. */
let sendingScale = false;
let queuedScale: number | null = null;

function showStatus(text: string) {
  statusEl.textContent = text;
  statusEl.hidden = false;
  window.clearTimeout(statusTimer);
  statusTimer = window.setTimeout(() => (statusEl.hidden = true), 5000);
}

/** Shows a slider's value (a percentage unless `text` says otherwise), and fills its track up to the thumb. */
function showRange(slider: HTMLInputElement, output: HTMLOutputElement, value: number, text = `${Math.round(value * 100)}%`) {
  output.textContent = text;
  const min = Number(slider.min);
  const max = Number(slider.max);
  const fill = max > min ? ((value - min) / (max - min)) * 100 : 0;
  slider.style.setProperty("--fill", `${fill}%`);
}

const showScale = (scale: number) => showRange(scaleEl, scaleValueEl, scale);
const showUiScale = (scale: number) => showRange(uiScaleEl, uiScaleValueEl, scale);
const showSlide = (secs: number) => showRange(discordSlideEl, discordSlideValueEl, secs, `${secs} s`);

/** `mins` as the dropdown words it: "15 minutes", "1 hour", "3 days", "1 week". */
function periodText(mins: number): string {
  const [count, unit] =
    mins % 10080 === 0 ? [mins / 10080, "week"] : mins % 1440 === 0 ? [mins / 1440, "day"] : mins % 60 === 0 ? [mins / 60, "hour"] : [mins, "minute"];
  return `${count} ${unit}${count === 1 ? "" : "s"}`;
}

function showRecent(takeover: boolean, mins: number, choices: number[]) {
  const values = choices.map(String);
  if ([...discordRecentMinsEl.options].map((o) => o.value).join() !== values.join()) {
    discordRecentMinsEl.replaceChildren(...choices.map((m) => new Option(periodText(m), String(m))));
  }
  discordRecentMinsEl.value = String(mins);
  discordRecentMinsEl.disabled = !takeover;
  discordRecentOverrideEl.checked = takeover;
}

function render(view: SettingsView) {
  // Follows Windows' main display, whichever that is; the displays below pin the shelf to one.
  const main = new Option("Follow main display", "");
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
  onTopEl.checked = view.onTop;
  autostartEl.checked = view.autostart;
  showDiscord(view.discordOn, view.discord, view.discordChoice);
  showRecent(view.discordRecentOverride, view.discordRecentMins, view.recentMins);
  discordSlideEl.min = String(view.minSlideSecs);
  discordSlideEl.max = String(view.maxSlideSecs);
  if (!draggingSlide) {
    discordSlideEl.value = String(view.slideSecs);
    showSlide(view.slideSecs);
  }
  showTheme(view.theme);
  uiScaleEl.min = String(view.minUiScale);
  uiScaleEl.max = String(view.maxUiScale);
  if (!draggingUiScale) {
    uiScaleEl.value = String(view.uiScale);
    showUiScale(view.uiScale);
  }
  uiScaleResetEl.disabled = view.uiScale === 1;
}

function showDiscord(on: boolean, status: DiscordStatus, choice: DiscordChoice | null) {
  discordOnEl.checked = on;
  for (const button of discordStatusEl.querySelectorAll<HTMLButtonElement>("button")) {
    const value = button.dataset.discord as DiscordStatus;
    button.setAttribute("aria-pressed", String(value === status));
  }
  discordModeEl.textContent = DISCORD_MODES[status];
  // The choices and their settings show only while the status is on, and each choice's own
  // setting only while it is picked.
  discordModeRowEl.hidden = !on;
  discordChoiceRowEl.hidden = !on || status !== "chosen";
  discordSlideRowEl.hidden = !on || status !== "slideshow";
  // A new unlock can take over only from another choice: Latest shows it anyway.
  discordRecentRowEl.hidden = !on || status === "latest";
  discordChoiceEl.textContent = choice
    ? `${choice.title} · ${choice.gameName}`
    : "None yet. Use Choose… and click an achievement.";
  void showChoiceIcon(choice);
}

/** Drawn cup for an achievement without an icon, as on the shelf. */
const FALLBACK_ICON =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M7 4h10v5a5 5 0 0 1-10 0V4z"/><path d="M7 6H4.5a2.5 2.5 0 0 0 2.9 3.9M17 6h2.5a2.5 2.5 0 0 1-2.9 3.9"/>' +
  '<path d="M12 14v4M8.5 20h7"/></svg>';

/** The choice whose icon is shown, so a settings update doesn't load it again. */
let shownIconKey: string | null = null;

async function showChoiceIcon(choice: DiscordChoice | null) {
  const key = choice ? `${choice.key.source}|${choice.key.gameId}|${choice.key.apiName}|${choice.icon}` : "";
  if (key === shownIconKey) return;
  shownIconKey = key;
  discordChoiceIconEl.innerHTML = FALLBACK_ICON;
  if (!choice?.icon) return;
  const args = { source: choice.key.source, gameId: choice.key.gameId, icon: choice.icon };
  // The original shows at once; the enlarged icon replaces it when ready, which takes a moment
  // the first time.
  const original = invoke<string | null>("get_icon", args).catch(() => null);
  const enlarged = invoke<string | null>("get_icon", { ...args, hd: true }).catch(() => null);
  let showingEnlarged = false;
  const show = async (url: string | null, isEnlarged: boolean) => {
    // Another choice may have been made while this one loaded.
    if (!url || shownIconKey !== key || showingEnlarged) return;
    const img = document.createElement("img");
    img.alt = "";
    img.src = url;
    // Decoded first, so the icon shown until now stays up meanwhile.
    await img.decode().catch(() => {});
    if (shownIconKey !== key || showingEnlarged) return;
    showingEnlarged = isEnlarged;
    discordChoiceIconEl.replaceChildren(img);
  };
  void original.then((url) => show(url, false));
  await enlarged.then((url) => show(url, true));
}

function showTheme(theme: Theme) {
  for (const button of themeEl.querySelectorAll<HTMLButtonElement>("button")) {
    button.setAttribute("aria-pressed", String(button.dataset.theme === theme));
  }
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

// The shelf's levels are set in the picker, beside the trophies on them.
trophyOpenEl.addEventListener("click", () => void invoke("open_trophy_picker").catch((err) => showStatus(String(err))));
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
// The window zooms when the UI size slider is let go rather than as it moves, since zooming
// the window under the pointer would move the slider away from it mid-drag.
uiScaleEl.addEventListener("input", () => showUiScale(uiScaleEl.valueAsNumber));
uiScaleEl.addEventListener("change", () => void call("set_app_ui_scale", { scale: uiScaleEl.valueAsNumber }));
uiScaleEl.addEventListener("pointerdown", () => (draggingUiScale = true));
uiScaleResetEl.addEventListener("click", () => void call("set_app_ui_scale", { scale: 1 }));
// Saved when let go: each change restarts the trophy shown on Discord.
discordSlideEl.addEventListener("input", () => showSlide(discordSlideEl.valueAsNumber));
discordSlideEl.addEventListener("change", () => void call("set_discord_slide_secs", { secs: discordSlideEl.valueAsNumber }));
const setRecent = () =>
  void call("set_discord_recent", { takeover: discordRecentOverrideEl.checked, mins: Number(discordRecentMinsEl.value) });
discordRecentOverrideEl.addEventListener("change", setRecent);
discordRecentMinsEl.addEventListener("change", setRecent);
discordSlideEl.addEventListener("pointerdown", () => (draggingSlide = true));
for (const type of ["pointerup", "pointercancel"]) {
  window.addEventListener(type, () => {
    draggingScale = false;
    draggingUiScale = false;
    draggingSlide = false;
  });
}
uiScaleControls();
onTopEl.addEventListener("change", () => void call("set_keep_on_top", { value: onTopEl.checked }));
autostartEl.addEventListener("change", () => void call("set_start_with_windows", { value: autostartEl.checked }));
discordOnEl.addEventListener("change", () => void call("set_discord_on", { on: discordOnEl.checked }));
for (const button of discordStatusEl.querySelectorAll<HTMLButtonElement>("button")) {
  button.addEventListener("click", () => void call("set_discord_status", { status: button.dataset.discord as DiscordStatus }));
}
discordChooseEl.addEventListener("click", () => void invoke("open_discord_picker").catch((err) => showStatus(String(err))));
for (const button of themeEl.querySelectorAll<HTMLButtonElement>("button")) {
  button.addEventListener("click", () => void call("set_app_theme", { theme: button.dataset.theme as Theme }));
}
slidingSeg(themeEl);
slidingSeg(discordStatusEl);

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

/* Steam Community: signed in from the exporter to post shelves; only signing out is offered here. */
const steamCommunityEl = byId<HTMLDivElement>("steam-community-signed-in");
const steamCommunityDisconnectEl = byId<HTMLButtonElement>("steam-community-disconnect");
steamCommunityDisconnectEl.addEventListener("click", async () => {
  try {
    await invoke("steam_community_disconnect");
    steamCommunityEl.hidden = true;
  } catch (err) {
    showStatus(String(err));
  }
});
invoke<boolean>("steam_community_signed_in")
  .then((signedIn) => (steamCommunityEl.hidden = !signedIn))
  .catch(() => (steamCommunityEl.hidden = true));

// Changes made from the tray menu.
listen<SettingsView>("settings-changed", (event) => render(event.payload));
invoke<SettingsView>("get_settings").then(render).catch((err) => showStatus(String(err)));
getVersion()
  .then((version) => (versionEl.textContent = `v${version}`))
  .catch(() => versionEl.parentElement?.remove());

/** Shows the update found while the shelf runs, ready to install. */
function offerUpdate(version: string) {
  updateEl.textContent = `Install v${version}`;
  updateEl.title = "Installs the update and restarts the shelf";
  updateEl.hidden = false;
}
updateEl.addEventListener("click", () => invoke("install_update").catch(console.error));
listen<{ version: string }>("update-available", ({ payload }) => offerUpdate(payload.version));
invoke<string | null>("get_available_update")
  .then((version) => version && offerUpdate(version))
  .catch(console.error);

// Escape hides an open info tooltip until the pointer or focus leaves its button.
document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  for (const info of document.querySelectorAll<HTMLElement>(".info:hover, .info:focus-within")) {
    info.classList.add("info-dismissed");
  }
});
for (const info of document.querySelectorAll<HTMLElement>(".info")) {
  const reset = () => info.classList.remove("info-dismissed");
  info.addEventListener("mouseleave", reset);
  info.addEventListener("focusout", reset);
}
