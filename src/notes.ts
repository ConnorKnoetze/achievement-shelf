import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { uiScaleControls } from "./uiscale";

/** Matches `ReleaseNotes` in src-tauri/src/release_notes.rs. */
interface ReleaseNotes {
  version: string;
  notes: string;
}

const versionEl = document.getElementById("version") as HTMLSpanElement;
const notesEl = document.getElementById("notes") as HTMLDivElement;
const closeEl = document.getElementById("close") as HTMLButtonElement;

/**
 * Inline Markdown: **bold** and `code`; a [link](url) keeps only its text, since the window
 * opens nothing. Built from text nodes, so nothing in the notes is read as HTML.
 */
function inline(text: string): Node[] {
  const nodes: Node[] = [];
  const pattern = /\*\*(.+?)\*\*|`([^`]+)`|\[([^\]]+)\]\([^)]*\)/g;
  let last = 0;
  for (const match of text.matchAll(pattern)) {
    const at = match.index ?? 0;
    if (at > last) nodes.push(document.createTextNode(text.slice(last, at)));
    const [, bold, code, link] = match;
    if (bold !== undefined) {
      const el = document.createElement("strong");
      el.append(...inline(bold));
      nodes.push(el);
    } else if (code !== undefined) {
      const el = document.createElement("code");
      el.textContent = code;
      nodes.push(el);
    } else {
      nodes.push(document.createTextNode(link));
    }
    last = at + match[0].length;
  }
  if (last < text.length) nodes.push(document.createTextNode(text.slice(last)));
  return nodes;
}

/**
 * The release notes are written as AGENTS.md asks: `### New`, `### Improved` and `### Fixed`
 * groups of `- ` bullets. Headings, bullets and plain paragraphs are drawn; anything else
 * shows as text.
 */
function render(markdown: string): Node[] {
  const blocks: Node[] = [];
  let list: HTMLUListElement | null = null;
  let paragraph: HTMLParagraphElement | null = null;

  for (const raw of markdown.replace(/\r/g, "").split("\n")) {
    const line = raw.trim();
    const heading = /^#{1,6}\s+(.*)$/.exec(line);
    const bullet = /^[-*]\s+(.*)$/.exec(line);
    if (heading) {
      list = paragraph = null;
      const el = document.createElement("h2");
      el.append(...inline(heading[1]));
      blocks.push(el);
    } else if (bullet) {
      paragraph = null;
      if (!list) blocks.push((list = document.createElement("ul")));
      const item = document.createElement("li");
      item.append(...inline(bullet[1]));
      list.append(item);
    } else if (!line) {
      list = paragraph = null;
    } else if (list && raw.startsWith(" ") && list.lastElementChild) {
      // An indented line carries on the bullet above it.
      list.lastElementChild.append(" ", ...inline(line));
    } else if (paragraph) {
      paragraph.append(" ", ...inline(line));
    } else {
      list = null;
      paragraph = document.createElement("p");
      paragraph.append(...inline(line));
      blocks.push(paragraph);
    }
  }
  return blocks;
}

uiScaleControls();
closeEl.addEventListener("click", () => void getCurrentWindow().close());
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape") void getCurrentWindow().close();
});

invoke<ReleaseNotes | null>("get_release_notes")
  .then((notes) => {
    if (!notes) return void getCurrentWindow().close();
    versionEl.textContent = `v${notes.version}`;
    notesEl.replaceChildren(...render(notes.notes));
    closeEl.focus();
  })
  .catch(() => void getCurrentWindow().close());
