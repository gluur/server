// @ts-check
// A text that somebody pastes and the device types on the computer. It can be a password: it is nowhere else than in the field, and only as long as
// the panel is open.

import { get } from "./dom.js";
import { hasKey } from "./keys.js";

/** The server takes no longer text at once. */
const MAX = 10_000;
/** More different ones than this are only counted. */
const SHOWN = 24;

const panel = get("paste", HTMLElement);
const field = get("paste-text", HTMLTextAreaElement);
const send = get("paste-type", HTMLButtonElement);
const going = get("paste-going", HTMLElement);
const stop = get("paste-stop", HTMLButtonElement);
const result = get("paste-result", HTMLElement);

/** @type {import("./live.js").Live | undefined} */
let live;
/** Lets go of all keys, or the server takes one that is still down for a wish to stop. */
let release = () => {};
let works = false;
/** How many characters are being typed, or 0. */
let all = 0;
let done = 0;
/** Which text of this page it is. The end of one that was stopped can come later. */
let turn = 0;

/** @param {number} n */
const characters = (n) => `${n.toLocaleString("en")} ${n === 1 ? "character" : "characters"}`;

/** What has no key, and how often it is there. @param {string} text */
export function without(text) {
  /** @type {Map<string, number>} */
  const found = new Map();
  for (const c of text) if (!hasKey(c)) found.set(c, (found.get(c) ?? 0) + 1);
  return found;
}

/** Many of them cannot be seen. @param {string} c */
const shown = (c) => /[\p{L}\p{N}\p{P}\p{S}]/u.test(c) ? c : `U+${c.codePointAt(0)?.toString(16).toUpperCase().padStart(4, "0")}`;

function check() {
  const text = field.value;
  const length = [...text].length;
  const wrong = without(text);
  get("paste-count", HTMLElement).textContent = length > MAX ? `${characters(length)}. Gluur can type ${MAX.toLocaleString("en")} at a time.` : length ? characters(length) : "";
  const list = [...wrong].slice(0, SHOWN).map(([c, n]) => {
    const [item, sign] = [document.createElement("li"), document.createElement("b")];
    sign.textContent = shown(c);
    item.append(sign, n > 1 ? ` ${n} times` : "");
    return item;
  });
  if (wrong.size > SHOWN) {
    const more = document.createElement("li");
    more.textContent = `and ${wrong.size - SHOWN} more`;
    list.push(more);
  }
  get("paste-signs", HTMLElement).replaceChildren(...list);
  get("paste-wrong", HTMLElement).hidden = !wrong.size;
  send.disabled = !works || !length || length > MAX || wrong.size > 0 || all > 0;
}

function draw() {
  going.hidden = !all;
  send.hidden = field.readOnly = all > 0;
  get("paste-far", HTMLElement).textContent = `${done.toLocaleString("en")} of ${characters(all)}`;
  get("paste-bar", HTMLProgressElement).value = all ? done / all : 0;
  check();
}

/** @param {import("./live.js").End} end */
function ended(end) {
  const far = `Stopped after about ${done.toLocaleString("en")} of ${characters(all)}`;
  const look = "Look at the screen before you go on.";
  const none = done ? far : "Nothing was typed";
  result.textContent = {
    done: `${characters(all)} typed.`,
    stopped: `${far}.`,
    keys: `${far}, because you pressed a key.`,
    control: `${none}, because this page does not control the computer now.`,
    lost: `${far}, because keyboard and mouse stopped working. ${look}`,
    usb: `${none}, because the computer does not see the keyboard. It is off, or the USB cable is not connected.`,
    asleep: `${none}, because the computer slept. It may be waking up now. ${look}`,
    connection: `${far}, because the connection was lost. ${look}`,
  }[end];
  all = 0;
  if (end === "done") field.value = "";
  draw();
  if (panel.matches(":popover-open")) field.focus();
}

/** @param {import("./live.js").Live} l @param {() => void} r */
export function setPaste(l, r) {
  live = l;
  release = r;
  l.ontyping = (id, now, _, end) => {
    if (!all || (id !== turn && end !== "connection")) return;
    // It is not known when the connection is gone.
    if (end !== "connection") done = now;
    if (end) ended(end);
    else draw();
  };
}

/** Whether keyboard and mouse work and belong to this page. @param {boolean} now */
export function followPaste(now) {
  works = now;
  check();
}

export function closePaste() {
  if (panel.matches(":popover-open")) panel.hidePopover();
  forget();
}

/** Nothing is typed any more, and the text is gone. */
function forget() {
  if (all) live?.stopPaste();
  all = 0;
  field.value = "";
  result.textContent = "";
  draw();
}

field.addEventListener("input", () => {
  result.textContent = "";
  check();
});
get("paste-remove", HTMLButtonElement).addEventListener("click", () => {
  field.value = [...field.value].filter(hasKey).join("");
  check();
  field.focus();
});
get("paste-form", HTMLFormElement).addEventListener("submit", (e) => {
  e.preventDefault();
  check();
  if (send.disabled) return;
  all = [...field.value].length;
  done = 0;
  result.textContent = "";
  release();
  live?.paste(++turn, field.value);
  draw();
  stop.focus();
});
stop.addEventListener("click", () => live?.stopPaste());
panel.addEventListener("beforetoggle", (e) => {
  if (/** @type {ToggleEvent} */ (e).newState === "closed") forget();
});
window.addEventListener("pagehide", forget);
draw();
