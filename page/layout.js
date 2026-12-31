// @ts-check
// The keyboard layout of the computer that a person chose. The keyboard on the screen and "Paste text" share it, and the browser keeps it.

import { LAYOUTS } from "./layouts.js";

const KEPT = "gluur-layout";
/** What comes from a key that waits for the next one, and a space. The server has the same rule in `layouts.rs`. */
const ALONE = "^~`";

/** Tells of a "change". */
export const changed = new EventTarget();
let name = "us";
try {
  const last = localStorage.getItem(KEPT) ?? "";
  if (Object.hasOwn(LAYOUTS, last)) name = last;
} catch { /* this browser keeps nothing */ }

/** The one that counts now, as in `layouts.js`. */
export const layout = () => name;

/** Makes a list that shows the layout and changes it. @param {HTMLSelectElement} list */
export function offer(list) {
  list.append(...Object.entries(LAYOUTS).map(([id, { name }]) => new Option(name, id)));
  list.value = name;
  changed.addEventListener("change", () => { list.value = name; });
  list.addEventListener("change", () => {
    name = list.value;
    try { localStorage.setItem(KEPT, name); } catch { /* then it is US the next time */ }
    changed.dispatchEvent(new Event("change"));
  });
}

/** All characters that this layout can type. @param {string} name */
export function typable(name) {
  const { keys, dead } = LAYOUTS[name];
  const all = new Set([" ", "\n", "\t"]);
  for (const c of keys.flat().join("")) if (!(c in dead) || ALONE.includes(c)) all.add(c);
  for (const pairs of Object.values(dead)) [...pairs].forEach((c, i) => { if (i % 2) all.add(c); });
  return all;
}

/** What has no key, and how often it is there. @param {string} text @param {string} name of the layout */
export function without(text, name) {
  const all = typable(name);
  /** @type {Map<string, number>} */
  const found = new Map();
  for (const c of text) if (!all.has(c)) found.set(c, (found.get(c) ?? 0) + 1);
  return found;
}
