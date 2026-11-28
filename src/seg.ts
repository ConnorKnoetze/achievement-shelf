/**
 * Turns a `.seg` group of buttons into a sliding segmented control, like iOS's: one pill thumb
 * sits behind the pressed button (the one with `aria-pressed="true"`) and glides to whichever
 * is pressed next. Holding any button brings the thumb to it at once, and from there it can be
 * dragged: its centre follows the pointer within the
 * track, morphing between the buttons' sizes as it passes them, the nearest scrolling box
 * scrolls when the pointer nears its edge, and letting go clicks the button beneath it.
 *
 * The group's own click handlers still do the selecting, and it may redraw its buttons freely;
 * the thumb follows `aria-pressed` and the buttons on its own. To let the thumb glide, redraw
 * by removing and adding buttons rather than with `replaceChildren`, which would take the
 * thumb out too.
 */
export function slidingSeg(group: HTMLElement) {
  /** How near the scrolling box's edge the pointer starts scrolling it, and how fast at most. */
  const EDGE = 56;
  const SPEED = 14;
  const thumb = document.createElement("span");
  thumb.className = "seg-thumb";
  thumb.setAttribute("aria-hidden", "true");
  group.prepend(thumb);
  group.classList.add("seg-live");

  let drag: {
    id: number;
    startX: number;
    x: number;
    /** Where on the thumb it was grabbed, from its centre. */
    grab: number;
    moved: boolean;
    start: HTMLButtonElement;
    over: HTMLButtonElement;
    frame: number;
  } | null = null;
  let suppressClick = false;

  const buttons = () => [...group.querySelectorAll<HTMLButtonElement>(":scope > button")];
  const pressed = () => group.querySelector<HTMLButtonElement>(':scope > button[aria-pressed="true"]');
  const press = (on: HTMLButtonElement) => {
    for (const button of buttons()) button.setAttribute("aria-pressed", String(button === on));
  };
  const setThumb = (x: number, width: number) => {
    thumb.style.setProperty("--x", `${x}px`);
    thumb.style.setProperty("--w", `${width}px`);
  };
  /**
   * Where a button sits along the group's content. A `.seg-pin` button is sticky, so its offset
   * moves as the group scrolls; it is taken from its neighbour instead, as if it weren't pinned
   * (the buttons sit edge to edge).
   */
  const leftOf = (button: HTMLButtonElement): number => {
    if (!button.classList.contains("seg-pin")) return button.offsetLeft;
    const prev = button.previousElementSibling;
    if (prev instanceof HTMLButtonElement) return leftOf(prev) + prev.offsetWidth;
    const next = button.nextElementSibling;
    return next instanceof HTMLButtonElement ? next.offsetLeft - button.offsetWidth : button.offsetLeft;
  };

  /**
   * Rests the thumb on the pressed button. With `glide` it slides there; without, as when the
   * group is first drawn or resized, it jumps. It is left alone while it is being dragged.
   */
  const place = (glide: boolean) => {
    if (drag?.moved) return;
    if (thumb.parentElement !== group) {
      group.prepend(thumb);
      glide = false;
    }
    const button = pressed();
    thumb.hidden = !button;
    if (!button) return;
    if (!glide) thumb.classList.remove("glide");
    setThumb(leftOf(button), button.offsetWidth);
    if (!glide) {
      void thumb.offsetWidth; // Lands the jump before the glide comes back.
      thumb.classList.add("glide");
    }
  };

  /** The box that scrolls the group: the group itself, or the nearest ancestor that scrolls. */
  const scroller = () => {
    for (let box: HTMLElement | null = group; box; box = box.parentElement) {
      if (box.scrollWidth > box.clientWidth && /auto|scroll/.test(getComputedStyle(box).overflowX)) return box;
    }
    return null;
  };

  /**
   * When part of the group is scrolled out of sight, scrolls the pressed button to the middle
   * of the scrolling box, or as near as the box's ends allow (the browser stops it there).
   */
  const reveal = (smooth: boolean) => {
    const button = pressed();
    const box = scroller();
    if (!button || !box) return;
    const view = box.getBoundingClientRect();
    const { left, right } = button.getBoundingClientRect();
    const by = Math.round((left + right) / 2 - (view.left + view.right) / 2);
    if (!by) return;
    const instant = !smooth || matchMedia("(prefers-reduced-motion: reduce)").matches;
    box.scrollBy({ left: by, behavior: instant ? "instant" : "smooth" });
  };

  /** Which button is pressed, by its data, so a redrawn copy of the same one isn't news. */
  const pressedKey = () => {
    const button = pressed();
    if (!button) return "";
    const data = JSON.stringify(button.dataset);
    return data === "{}" ? (button.textContent ?? "") : data;
  };
  let shownKey = pressedKey();

  // Whether anything has scrolled under the start of the group, for a pinned button's shadow.
  group.addEventListener("scroll", () => group.classList.toggle("scrolled", group.scrollLeft > 0), { passive: true });
  new ResizeObserver(() => place(false)).observe(group);
  new MutationObserver(() => {
    place(true);
    const key = pressedKey();
    // A new selection is brought into view, but not one the thumb is still held or dragged on
    // (scrolling then would pull the button out from under the pointer).
    if (key !== shownKey && !drag) {
      // The first selection drawn jumps into view; later ones scroll there.
      reveal(shownKey !== "");
      shownKey = key;
    }
  }).observe(group, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ["aria-pressed"],
  });
  place(false);
  requestAnimationFrame(() => reveal(false));

  /** A pointer's position along the group's content, which the thumb and buttons are placed in. */
  const contentX = (clientX: number) => clientX - group.getBoundingClientRect().left - group.clientLeft + group.scrollLeft;

  const tick = () => {
    if (!drag) return;
    const box = scroller();
    if (box) {
      // Gently at the start of the edge, quickening the nearer the pointer gets.
      const { left, right } = box.getBoundingClientRect();
      const depth = drag.x < left + EDGE ? -(left + EDGE - drag.x) : drag.x > right - EDGE ? drag.x - (right - EDGE) : 0;
      if (depth) box.scrollLeft += Math.sign(depth) * SPEED * Math.min(1, Math.abs(depth) / EDGE) ** 2;
    }

    // The centre is held between the first and last buttons' centres so the thumb never leaves
    // the track (past an end it would widen the scrollable area, which the edge scrolling would
    // then chase). Between two buttons its left edge and width blend from one to the other by
    // how far along it is, so it changes size smoothly as it goes.
    const all = buttons();
    if (!all.length) return;
    const spans = all.map((b) => {
      const left = leftOf(b);
      return { left, width: b.offsetWidth, centre: left + b.offsetWidth / 2 };
    });
    const centre = Math.min(Math.max(contentX(drag.x) - drag.grab, spans[0].centre), spans[spans.length - 1].centre);
    let i = 0;
    while (i < spans.length - 2 && centre > spans[i + 1].centre) i++;
    const a = spans[i];
    const b = spans[Math.min(i + 1, spans.length - 1)];
    const t = b === a ? 0 : (centre - a.centre) / (b.centre - a.centre);
    setThumb(a.left + (b.left - a.left) * t, a.width + (b.width - a.width) * t);

    const over = all[t < 0.5 ? i : Math.min(i + 1, all.length - 1)];
    if (over !== drag.over) {
      drag.over = over;
      press(over);
    }
    drag.frame = requestAnimationFrame(tick);
  };

  const end = (commit: boolean) => {
    if (!drag) return;
    cancelAnimationFrame(drag.frame);
    const { moved, start, over } = drag;
    drag = null;
    group.classList.remove("pressed", "dragging");
    if (!moved) {
      // A plain press and release is left to the click that follows. Called off, the thumb
      // goes back to the button that was pressed before.
      if (!commit && over !== start) {
        press(start.isConnected ? start : over);
        place(true);
      }
      return;
    }
    if (commit && over !== start && over.isConnected) {
      over.click();
    } else {
      press(start.isConnected ? start : over);
      place(true);
      shownKey = pressedKey();
      reveal(true);
    }
    // The release isn't also a click on whichever button it ended over.
    suppressClick = true;
    setTimeout(() => (suppressClick = false));
  };

  group.addEventListener(
    "click",
    (event) => {
      if (suppressClick) event.stopPropagation();
    },
    true,
  );
  group.addEventListener("pointerdown", (event) => {
    const button = (event.target as Element).closest<HTMLButtonElement>("button");
    if (event.button !== 0 || !button || button.parentElement !== group || button.disabled) return;
    const start = pressed() ?? button;
    drag = {
      id: event.pointerId,
      startX: event.clientX,
      x: event.clientX,
      // From the button as seen, which for a pinned one may be off its place in the row.
      grab: event.clientX - (button.getBoundingClientRect().left + button.offsetWidth / 2),
      moved: false,
      start,
      over: button,
      frame: 0,
    };
    // Held on another button, the thumb glides over to it and can be dragged on from there.
    if (button !== start) press(button);
    group.classList.add("pressed");
  });
  group.addEventListener("pointermove", (event) => {
    if (!drag || event.pointerId !== drag.id) return;
    drag.x = event.clientX;
    if (!drag.moved && Math.abs(drag.x - drag.startX) > 4) {
      drag.moved = true;
      group.classList.add("dragging");
      // Captured only once it is a drag, so a plain click still lands on its button.
      group.setPointerCapture(drag.id);
      drag.frame = requestAnimationFrame(tick);
    }
  });
  group.addEventListener("pointerup", (event) => {
    if (drag?.id === event.pointerId) end(true);
  });
  group.addEventListener("pointercancel", (event) => {
    if (drag?.id === event.pointerId) end(false);
  });
  group.addEventListener("keydown", (event) => {
    if (!drag || event.key !== "Escape") return;
    if (!drag.moved) {
      // Called off while still held, the release that follows isn't a click either.
      suppressClick = true;
      window.addEventListener("pointerup", () => setTimeout(() => (suppressClick = false)), { once: true });
    }
    end(false);
  });
}
