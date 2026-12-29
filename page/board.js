// @ts-check
// A keyboard on the screen, for keys that the own one does not have. It says which key is pressed and not which character: that depends on the
// computer. The letters on it are those of the layout that the person chose. It can be moved, and holds on to the edges.

import { get } from "./dom.js";
import { MODIFIERS } from "./keys.js";
import { changed, layout, offer } from "./layout.js";
import { LAYOUTS } from "./layouts.js";

/** So near to an edge it jumps there. */
const NEAR = 28;
/** One press of an arrow key. */
const STEP = 32;
const PLACE = "gluur-keyboard-place";

/**
 * Rows of keys: the name in `keys.js`, how wide it is, and what is on it if the layout does not say that. `-` is a gap.
 * @typedef {[string, number?, string?][]} Row
 */

/** The keys that differ between layouts, in the order of `layouts.js`. */
const ROWS = [
  ["Backquote", ..."1234567890".split("").map((c) => `Digit${c}`), "Minus", "Equal"],
  [..."QWERTYUIOP".split("").map((c) => `Key${c}`), "BracketLeft", "BracketRight"],
  [..."ASDFGHJKL".split("").map((c) => `Key${c}`), "Semicolon", "Quote", "Backslash"],
  ["IntlBackslash", ..."ZXCVBNM".split("").map((c) => `Key${c}`), "Comma", "Period", "Slash"],
];

/** What is on each of them alone, with Shift and with AltGr. @returns {Map<string, string[]>} */
function signs() {
  const { keys } = LAYOUTS[layout()];
  return new Map(ROWS.flatMap((row, r) => row.map((code, i) => [code, keys.map((level) => [...level[r]][i].trim())])));
}

/** @param {string[]} codes @returns {Row} */
const plain = (codes) => codes.map((c) => [c]);
/** @param {number} from @param {number} to @returns {Row} */
const functions = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => [`F${from + i}`, 1, `F${from + i}`]);

/** @type {Row} */
const LAST = [["ControlLeft", 1.25, "Ctrl"], ["MetaLeft", 1.25, "Win"], ["AltLeft", 1.25, "Alt"], ["Space", 7.5, "Space"], ["AltRight", 1.25, "AltGr"], ["ContextMenu", 1.25, "Menu"], ["ControlRight", 1.25, "Ctrl"]];

/** `more`: the layout has the key beside the left Shift. Then Enter is high, as on such a keyboard. @param {boolean} more @returns {Row[]} */
const main = (more) => [
  [["Escape", 1.5, "Esc"], ...functions(1, 12)],
  [...plain(ROWS[0]), ["Backspace", 2, "\u232b"]],
  [["Tab", 1.5, "Tab"], ...plain(ROWS[1]), more ? ["Enter", 1.5, "Enter"] : ["Backslash", 1.5]],
  more
    ? [["CapsLock", 1.5, "Caps"], ...plain(ROWS[2]), ["-", 1.5]]
    : [["CapsLock", 1.75, "Caps"], ...plain(ROWS[2].slice(0, -1)), ["Enter", 2.25, "Enter"]],
  [["ShiftLeft", more ? 1.25 : 2.25, "Shift"], ...plain(ROWS[3].slice(more ? 0 : 1)), ["ShiftRight", 2.75, "Shift"]],
  LAST,
];
/** @type {Row[]} */
const MORE = [
  [["PrintScreen", 1, "PrtSc"], ["ScrollLock", 1, "ScrLk"], ["Pause", 1, "Pause"]],
  [["Insert", 1, "Ins"], ["Home", 1, "Home"], ["PageUp", 1, "PgUp"]],
  [["Delete", 1, "Del"], ["End", 1, "End"], ["PageDown", 1, "PgDn"]],
  [["-"]],
  [["-"], ["ArrowUp", 1, "\u2191"], ["-"]],
  [["ArrowLeft", 1, "\u2190"], ["ArrowDown", 1, "\u2193"], ["ArrowRight", 1, "\u2192"]],
];

/** A phone has no room for all at once, so there are two sides. The first one has all letters. @param {Map<string, string[]>} on @returns {Row[][]} */
function small(on) {
  const has = (/** @type {string} */ c) => /^\p{Script=Latin}$/u.test(on.get(c)?.[0] ?? "");
  const [upper, middle] = [ROWS[1], ROWS[2]].map((row) => row.filter((c) => c.startsWith("Key") || has(c)));
  const first = new Set([...ROWS[0].slice(1, 11), ...upper, ...middle, ...ROWS[3].slice(1, 10)]);
  /** @type {Row} */
  const back = [["Backspace", 1, "\u232b"]];
  const full = middle.length > 9;
  return [
    [
      plain(ROWS[0].slice(1, 11)),
      plain(upper),
      [...plain(middle), ...full ? [] : back],
      [["ShiftLeft", full ? 1.25 : 1.5, "Shift"], ...plain(ROWS[3].slice(1, 8)), ...full ? back : [], ["Enter", full ? 1.25 : 1.5, "Enter"]],
      [["side", 1.25, "F1 #"], ["ControlLeft", 1.25, "Ctrl"], ["MetaLeft", 1.25, "Win"], ["AltLeft", 1.25, "Alt"], ["Space", 3, "Space"], ["Comma"], ["Period"]],
    ],
    [
      functions(1, 6),
      functions(7, 12),
      plain(ROWS.flat().filter((c) => !first.has(c) && on.get(c)?.[0])),
      [["Escape", 1, "Esc"], ["Tab", 1, "Tab"], ["Insert", 1, "Ins"], ["Home", 1, "Home"], ["ArrowUp", 1, "\u2191"], ["End", 1, "End"], ["PageUp", 1, "PgUp"]],
      [["side", 1, "ABC"], ["ShiftLeft", 1, "Shift"], ["AltRight", 1, "AltGr"], ["Delete", 1, "Del"], ["ArrowLeft", 1, "\u2190"], ["ArrowDown", 1, "\u2193"], ["ArrowRight", 1, "\u2192"], ["PageDown", 1, "PgDn"]],
    ],
  ];
}
/** What the signs are called. @type {Record<string, string>} */
const SPOKEN = { Backspace: "Backspace", ArrowUp: "Up", ArrowDown: "Down", ArrowLeft: "Left", ArrowRight: "Right" };

export class Board {
  /**
   * @param {HTMLElement} page
   * @param {HTMLElement} stage it stays over this
   * @param {import("./input.js").InputSender} input
   */
  constructor(page, stage, input) {
    this.stage = stage;
    this.input = input;
    this.element = get("board", HTMLElement);
    this.open = get("board-open", HTMLButtonElement);
    this.wanted = false;
    this.works = false;
    this.side = 0;
    this.small = matchMedia("(max-width: 40rem)");
    /** Where it is: 0 is the left or upper edge and 1 the other one. So it stays at an edge when the window changes. */
    this.place = remembered();
    this.small.addEventListener("change", () => this.draw());
    const list = get("board-layout", HTMLSelectElement);
    offer(list);
    changed.addEventListener("change", () => this.draw());
    // Whoever chose with the mouse goes on typing. With the keys somebody may still be looking for the right one.
    let mouse = false;
    list.addEventListener("pointerdown", () => { mouse = true; });
    list.addEventListener("keydown", (e) => {
      mouse = false;
      if (e.key === "Escape") stage.focus();
    });
    list.addEventListener("change", () => { if (mouse) stage.focus(); });
    /** @type {import("./live.js").Locks | null} */
    this.locks = null;
    input.onlatch = () => this.showLatched();
    this.draw();

    const move = get("board-move", HTMLButtonElement);
    /** @type {{ id: number, x: number, y: number } | undefined} */
    let drag;
    const end = () => {
      drag = undefined;
      this.element.classList.remove("moves");
      remember(this.place);
    };
    move.addEventListener("pointerdown", (e) => {
      // The keys of the own keyboard still go to the computer.
      e.preventDefault();
      if (e.button) return;
      const box = this.element.getBoundingClientRect();
      drag = { id: e.pointerId, x: e.clientX - box.left, y: e.clientY - box.top };
      move.setPointerCapture(e.pointerId);
      this.element.classList.add("moves");
    });
    move.addEventListener("pointermove", (e) => {
      if (drag?.id === e.pointerId) this.moveTo(e.clientX - drag.x, e.clientY - drag.y, NEAR);
    });
    move.addEventListener("lostpointercapture", end);
    move.addEventListener("keydown", (e) => {
      const [x, y] = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key] ?? [0, 0];
      if (!x && !y) return;
      e.preventDefault();
      const box = this.element.getBoundingClientRect();
      this.moveTo(box.left + x * STEP, box.top + y * STEP, 0);
      remember(this.place);
    });
    const close = get("board-close", HTMLButtonElement);
    close.addEventListener("pointerdown", (e) => e.preventDefault());
    close.addEventListener("click", () => this.want(false));
    const size = new ResizeObserver(() => this.put());
    size.observe(stage);
    size.observe(this.element);
  }

  /** @param {boolean} wanted */
  want(wanted) {
    this.wanted = wanted;
    this.show();
  }

  /**
   * Whether keys arrive. Without that it is away, and comes back with it. The computer alone knows what is locked.
   * @param {boolean} works @param {import("./live.js").Locks | null} locks
   */
  follow(works, locks) {
    this.works = works;
    this.locks = locks;
    this.showLatched();
    this.show();
  }

  show() {
    const hidden = !this.wanted || !this.works;
    if (hidden && !this.element.hidden) this.letGo();
    this.element.hidden = hidden;
    const word = this.wanted ? "Hide keyboard" : "Show keyboard";
    get("board-word", HTMLElement).textContent = word;
    // On a narrow screen there is only room for "Keyboard".
    this.open.setAttribute("aria-label", word);
    this.open.setAttribute("aria-pressed", String(this.wanted));
    this.put();
  }

  /** No key stays down. Modifiers do, because the other side of the keyboard has keys for them too. */
  letUp() {
    for (const b of this.element.querySelectorAll(".down")) {
      b.classList.remove("down");
      this.input.screenKey(b.getAttribute("data-key") ?? "", false);
    }
  }

  letGo() {
    this.letUp();
    if (this.input.latched) this.input.latch(this.input.latched);
  }

  /** Where it may be: over the picture, and not under the camera or the round corners of a phone. */
  area() {
    const stage = this.stage.getBoundingClientRect(), style = getComputedStyle(this.element);
    const safe = (/** @type {string} */ side) => parseFloat(style.getPropertyValue(`--safe-${side}`)) || 0;
    const left = Math.max(stage.left, safe("left")), right = Math.min(stage.right, innerWidth - safe("right"));
    return { left, top: stage.top, width: right - left, height: stage.height };
  }

  /** Inside of the picture, and at an edge when it is as near to it as this. @param {number} left @param {number} top @param {number} near */
  moveTo(left, top, near) {
    const [stage, box] = [this.area(), this.element.getBoundingClientRect()];
    const part = (/** @type {number} */ at, /** @type {number} */ room) => at <= near || room <= 0 ? 0 : at >= room - near ? 1 : at / room;
    this.place = {
      x: part(left - stage.left, stage.width - box.width),
      y: part(top - stage.top, stage.height - box.height),
    };
    this.put();
  }

  put() {
    if (this.element.hidden) return;
    const [stage, box] = [this.area(), this.element.getBoundingClientRect()];
    // On a low screen its upper part with the handle is there in any case.
    const at = (/** @type {number} */ from, /** @type {number} */ room, /** @type {number} */ part) => `${Math.round(from + Math.max(0, room) * part)}px`;
    this.element.style.left = at(stage.left, stage.width - box.width, this.place.x);
    this.element.style.top = at(stage.top, stage.height - box.height, this.place.y);
  }

  draw() {
    this.letUp();
    const on = signs();
    const more = Boolean(on.get("IntlBackslash")?.[0]);
    const parts = this.small.matches ? [small(on)[this.side]] : [main(more), MORE];
    get("board-keys", HTMLElement).replaceChildren(...parts.map((rows) => {
      const part = document.createElement("div");
      part.className = "board__part";
      part.append(...rows.map((row) => {
        const line = document.createElement("div");
        line.append(...row.map(([code, width = 1, label]) => this.key(code, width, label ?? on.get(code) ?? "", more)));
        return line;
      }));
      return part;
    }));
    this.showLatched();
  }

  /** @param {string} code @param {number} width @param {string | string[]} label what is on it, or all signs of the layout @param {boolean} more */
  key(code, width, label, more) {
    if (code === "-") {
      const gap = document.createElement("i");
      gap.style.flexGrow = String(width);
      return gap;
    }
    const b = document.createElement("button");
    b.type = "button";
    // Whoever has a keyboard to go from one to the next does not need this one.
    b.tabIndex = -1;
    b.dataset.key = code;
    b.style.flexGrow = String(width);
    if (typeof label === "string") {
      b.textContent = label;
      b.setAttribute("aria-label", code === "side" ? this.side ? "Letters" : "More keys" : SPOKEN[code] ?? label);
      if (code !== "Space") b.classList.add("other");
      if (code === "Enter" && more && !this.small.matches) b.classList.add("high");
    } else {
      const [alone, shifted, third] = label;
      // A letter is there once, and large.
      const once = alone.toUpperCase() === shifted;
      for (const [text, name] of [[once ? "" : shifted, "small"], [once ? shifted : alone, "span"], [third, "sup"]]) {
        if (!text) continue;
        const e = document.createElement(name);
        e.textContent = text;
        b.append(e);
      }
      b.setAttribute("aria-label", once ? shifted : alone);
    }

    const bit = MODIFIERS[code];
    const set = (/** @type {boolean} */ down) => {
      if (code === "side") {
        if (!down) return;
        this.side = 1 - this.side;
        this.draw();
      } else if (bit) {
        if (down) this.input.latch(bit);
      } else if (b.classList.contains("down") !== down) {
        b.classList.toggle("down", down);
        this.input.screenKey(code, down);
      }
    };
    b.addEventListener("pointerdown", (e) => {
      // Neither the own keyboard nor that of a phone loses its place.
      e.preventDefault();
      if (e.button) return;
      b.setPointerCapture(e.pointerId);
      set(true);
    });
    b.addEventListener("lostpointercapture", () => set(false));
    // Without a pointer, for example from a screen reader.
    b.addEventListener("click", (e) => {
      if (e.detail) return;
      set(true);
      set(false);
    });
    b.addEventListener("contextmenu", (e) => e.preventDefault());
    return b;
  }

  showLatched() {
    for (const b of this.element.querySelectorAll("[data-key]")) {
      const code = b.getAttribute("data-key") ?? "";
      const bit = MODIFIERS[code];
      const lock = { CapsLock: this.locks?.caps, ScrollLock: this.locks?.scroll }[code];
      if (bit) b.setAttribute("aria-pressed", String((this.input.latched & bit) !== 0));
      else if (lock === undefined) b.removeAttribute("aria-pressed");
      else b.setAttribute("aria-pressed", String(lock));
    }
  }
}

/** @returns {{ x: number, y: number }} */
function remembered() {
  try {
    const { x, y } = JSON.parse(localStorage.getItem(PLACE) ?? "");
    if ([x, y].every((n) => typeof n === "number" && n >= 0 && n <= 1)) return { x, y };
  } catch { /* there is none, or this browser keeps nothing */ }
  return { x: .5, y: 1 };
}

/** @param {{ x: number, y: number }} place */
function remember(place) {
  try { localStorage.setItem(PLACE, JSON.stringify(place)); } catch { /* then it is where it always begins */ }
}
