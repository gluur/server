// @ts-check
// The keyboard layout of the computer that a person chose. The keyboard on the screen and "Paste text" share it, and the browser keeps it.

import { LAYOUTS } from "./layouts.js";

const KEPT = "gluur-layout";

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
