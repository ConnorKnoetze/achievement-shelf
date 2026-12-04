import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The UI size controls every app window has. Ctrl + and Ctrl − make the windows larger or
 * smaller, and Ctrl 0 puts them back to normal, as in a browser. The backend zooms every window
 * but the shelf and saves the size, which the settings window also sets with its UI size
 * slider. The window's foot bar shows the size at its left, in each `[data-ui-scale]` slot;
 * clicking it goes back to 100%.
 */
export function uiScaleControls() {
  document.addEventListener("keydown", (event) => {
    if (!event.ctrlKey || event.altKey || event.metaKey) return;
    // "=" is the plus key without Shift; "+" and "-" also come from the number pad.
    const steps = { "=": 1, "+": 1, "-": -1, "0": 0 }[event.key];
    if (steps === undefined) return;
    event.preventDefault();
    void invoke("step_app_ui_scale", { steps }).catch(() => {});
  });

  const indicators = [...document.querySelectorAll<HTMLElement>("[data-ui-scale]")].map((slot) => {
    const indicator = document.createElement("button");
    indicator.type = "button";
    indicator.className = "ui-scale-indicator";
    indicator.addEventListener("click", () => void invoke("set_app_ui_scale", { scale: 1 }).catch(() => {}));
    slot.replaceWith(indicator);
    return indicator;
  });

  let shown: number | null = null;
  const show = (scale: number) => {
    const changed = shown !== null && scale !== shown;
    shown = scale;
    const percent = `${Math.round(scale * 100)}%`;
    for (const indicator of indicators) {
      indicator.replaceChildren(icon(), Object.assign(document.createElement("span"), { className: "figure", textContent: percent }));
      // At 100% there is nothing to reset, so it only shows the size.
      indicator.disabled = scale === 1;
      indicator.title = scale === 1 ? "UI size. Ctrl + and Ctrl − change it" : "UI size. Click to reset to 100%";
      indicator.setAttribute("aria-label", scale === 1 ? `UI size ${percent}` : `UI size ${percent}. Reset to 100%`);
      // Restarts the pulse on every change, including one straight after another.
      indicator.classList.remove("ui-scale-changed");
      if (changed) {
        void indicator.offsetWidth;
        indicator.classList.add("ui-scale-changed");
      }
    }
  };

  listen<{ uiScale: number }>("settings-changed", (event) => show(event.payload.uiScale));
  invoke<{ uiScale: number }>("get_settings")
    .then((view) => show(view.uiScale))
    .catch(() => {});
}

/** A magnifying glass, for the size. */
function icon(): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", "M10.5 4a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13zM15.5 15.5 20 20");
  svg.append(path);
  return svg;
}
