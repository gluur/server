// @ts-check
// A keyboard on the screen, for keys that the own one does not have. It says which key is pressed and not which character: that depends on the
// computer. It can be moved, and holds on to the edges.

import { get } from "./dom.js";
import { MODIFIERS } from "./keys.js";

/** So near to an edge it jumps there. */
const NEAR = 28;
/** One press of an arrow key. */
const STEP = 32;
const PLACE = "gluur-keyboard-place";

/**
 * Rows of keys: the name in `keys.js`, what is on it, with a second line after a space, and how wide it is. `-` is a gap.
 * @typedef {[string, string, number?][]} Row
 */

/** @param {string} letters @returns {Row} */
const letters = (letters) => [...letters].map((c) => [`Key${c}`, c]);

/** @type {Row} */
const NUMBERS = [..."1234567890"].map((c, i) => [`Digit${c}`, `${"!@#$%^&*()"[i]} ${c}`]);
/** @param {number} from @param {number} to @returns {Row} */
const functions = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => [`F${from + i}`, `F${from + i}`]);

/** @type {Row[]} */
const MAIN = [
  [["Escape", "Esc", 1.5], ...functions(1, 12)],
  [["Backquote", "~ `"], ...NUMBERS, ["Minus", "_ -"], ["Equal", "+ ="], ["Backspace", "\u232b", 2]],
  [["Tab", "Tab", 1.5], ...letters("QWERTYUIOP"), ["BracketLeft", "{ ["], ["BracketRight", "} ]"], ["Backslash", "| \\", 1.5]],
  [["CapsLock", "Caps", 1.75], ...letters("ASDFGHJKL"), ["Semicolon", ": ;"], ["Quote", "\" '"], ["Enter", "Enter", 2.25]],
  [["ShiftLeft", "Shift", 2.25], ...letters("ZXCVBNM"), ["Comma", "< ,"], ["Period", "> ."], ["Slash", "? /"], ["ShiftRight", "Shift", 2.75]],
  [["ControlLeft", "Ctrl", 1.25], ["MetaLeft", "Win", 1.25], ["AltLeft", "Alt", 1.25], ["Space", "Space", 7.5], ["AltRight", "AltGr", 1.25], ["ContextMenu", "Menu", 1.25], ["ControlRight", "Ctrl", 1.25]],
];
/** @type {Row[]} */
const MORE = [
  [["PrintScreen", "PrtSc"], ["ScrollLock", "ScrLk"], ["Pause", "Pause"]],
  [["Insert", "Ins"], ["Home", "Home"], ["PageUp", "PgUp"]],
  [["Delete", "Del"], ["End", "End"], ["PageDown", "PgDn"]],
  [["-", ""]],
  [["-", ""], ["ArrowUp", "\u2191"], ["-", ""]],
  [["ArrowLeft", "\u2190"], ["ArrowDown", "\u2193"], ["ArrowRight", "\u2192"]],
];
/** A phone has no room for all at once, so there are two sides. @type {Row[][]} */
const SMALL = [
  [
    NUMBERS,
    letters("QWERTYUIOP"),
    [...letters("ASDFGHJKL"), ["Backspace", "\u232b"]],
    [["ShiftLeft", "Shift", 1.5], ...letters("ZXCVBNM"), ["Enter", "Enter", 1.5]],
    [["side", "F1 #", 1.25], ["ControlLeft", "Ctrl", 1.25], ["MetaLeft", "Win", 1.25], ["AltLeft", "Alt", 1.25], ["Space", "Space", 3], ["Comma", "< ,"], ["Period", "> ."]],
  ],
  [
    functions(1, 6),
    functions(7, 12),
    [["Backquote", "~ `"], ["Minus", "_ -"], ["Equal", "+ ="], ["BracketLeft", "{ ["], ["BracketRight", "} ]"], ["Backslash", "| \\"], ["Semicolon", ": ;"], ["Quote", "\" '"], ["Slash", "? /"]],
    [["Escape", "Esc"], ["Tab", "Tab"], ["Insert", "Ins"], ["Home", "Home"], ["ArrowUp", "\u2191"], ["End", "End"], ["PageUp", "PgUp"]],
    [["side", "ABC"], ["ShiftLeft", "Shift"], ["Delete", "Del"], ["ArrowLeft", "\u2190"], ["ArrowDown", "\u2193"], ["ArrowRight", "\u2192"], ["PageDown", "PgDn"]],
  ],
];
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

  /** Whether keys arrive. Without that it is away, and comes back with it. @param {boolean} works */
  follow(works) {
    this.works = works;
    this.show();
  }

  show() {
    const hidden = !this.wanted || !this.works;
    if (hidden && !this.element.hidden) this.letGo();
    this.element.hidden = hidden;
    this.open.textContent = this.wanted ? "Hide keyboard" : "Show keyboard";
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

  /** Inside of the picture, and at an edge when it is as near to it as this. @param {number} left @param {number} top @param {number} near */
  moveTo(left, top, near) {
    const [stage, box] = [this.stage.getBoundingClientRect(), this.element.getBoundingClientRect()];
    const part = (/** @type {number} */ at, /** @type {number} */ room) => at <= near || room <= 0 ? 0 : at >= room - near ? 1 : at / room;
    this.place = {
      x: part(left - stage.left, stage.width - box.width),
      y: part(top - stage.top, stage.height - box.height),
    };
    this.put();
  }

  put() {
    if (this.element.hidden) return;
    const [stage, box] = [this.stage.getBoundingClientRect(), this.element.getBoundingClientRect()];
    // On a low screen its upper part with the handle is there in any case.
    const at = (/** @type {number} */ from, /** @type {number} */ room, /** @type {number} */ part) => `${Math.round(from + Math.max(0, room) * part)}px`;
    this.element.style.left = at(stage.left, stage.width - box.width, this.place.x);
    this.element.style.top = at(stage.top, stage.height - box.height, this.place.y);
  }

  draw() {
    this.letUp();
    const parts = this.small.matches ? [SMALL[this.side]] : [MAIN, MORE];
    get("board-keys", HTMLElement).replaceChildren(...parts.map((rows) => {
      const part = document.createElement("div");
      part.className = "board__part";
      part.append(...rows.map((row) => {
        const line = document.createElement("div");
        line.append(...row.map(([code, label, width = 1]) => this.key(code, label, width)));
        return line;
      }));
      return part;
    }));
    this.showLatched();
  }

  /** @param {string} code @param {string} label @param {number} width */
  key(code, label, width) {
    if (code === "-") return document.createElement("i");
    const b = document.createElement("button");
    b.type = "button";
    // Whoever has a keyboard to go from one to the next does not need this one.
    b.tabIndex = -1;
    b.dataset.key = code;
    b.style.flexGrow = String(width);
    const [first, second] = label.split(" ");
    if (second) {
      const shifted = document.createElement("small");
      shifted.textContent = first;
      b.append(shifted, second);
      b.setAttribute("aria-label", code === "side" ? "More keys" : second);
    } else {
      b.textContent = first;
      b.setAttribute("aria-label", code === "side" ? "Letters" : SPOKEN[code] ?? first);
    }
    if (!/^(Key|Digit|Space)/.test(code) && !second || code === "side") b.classList.add("other");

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
      const bit = MODIFIERS[b.getAttribute("data-key") ?? ""];
      if (bit) b.setAttribute("aria-pressed", String((this.input.latched & bit) !== 0));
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
