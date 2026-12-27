// @ts-check
// The eyes over the wall. They are there when the computer sends no picture, or one that the device cannot show.

/** @typedef {{ asleep: boolean, size: string, what: string, advice: string }} Texts */

export class Peek {
  /** @param {HTMLElement} card */
  constructor(card) {
    this.card = card;
    /** @type {(() => void) | undefined} */
    this.stop = undefined;
  }

  /** @param {Texts} texts */
  show({ asleep, size, what, advice }) {
    this.card.hidden = false;
    this.card.classList.toggle("peek--asleep", asleep);
    for (const [name, text] of [["size", size], ["what", what], ["do", advice]]) {
      const line = /** @type {HTMLElement} */ (this.card.querySelector(`.peek__${name}`));
      // A screen reader reads it again at each change.
      if (line.textContent !== text) line.textContent = text;
      line.hidden = !text;
    }
    this.stop ??= followPointer(this.card);
  }

  hide() {
    this.card.hidden = true;
    this.stop?.();
    this.stop = undefined;
  }
}

// The eyes and the eyebrows follow the pointer or a finger. Without one, the CSS lets them look around.
// People who asked their system for less motion get a still face.
/** @param {HTMLElement} card @returns {() => void} */
function followPointer(card) {
  const find = (/** @type {string} */ name) => /** @type {SVGElement} */ (card.querySelector(name));
  const svg = find(".peek__eyes"), pupils = find(".peek__pupils"), left = find(".peek__brow--left"), right = find(".peek__brow--right");
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const at = { x: 0, y: 0 };
  let frame = 0;

  /** @param {SVGElement} part @param {"x" | "y"} way @param {number} value */
  const to = (part, way, value) => part.style.setProperty(`--to-${way}`, value.toFixed(1));

  function draw() {
    frame = 0;
    // The middle between the eyes is 158 from the left and 150 from the top. The whole picture is 316 wide.
    const box = svg.getBoundingClientRect(), unit = box.width / 316;
    const x = Math.max(-11, Math.min(11, ((at.x - box.left) / unit - 158) * .06));
    const y = Math.max(-13, Math.min(30, ((at.y - box.top) / unit - 150) * .12));
    // Up: both eyebrows go up. To a side: the eyebrow on that side. Down: both sink a little.
    const both = y < 0 ? -y * 1.15 : -y / 5, side = Math.abs(x) * .9;
    to(pupils, "x", x); to(pupils, "y", y);
    to(left, "y", -Math.min(18, both + (x < 0 ? side : 0)));
    to(right, "y", -Math.min(18, both + (x > 0 ? side : 0)));
  }
  /** @param {PointerEvent} e */
  function move(e) {
    if (still.matches) return;
    // A locked pointer has no position, only movement.
    if (document.pointerLockElement) {
      at.x = Math.max(0, Math.min(innerWidth, at.x + e.movementX)); at.y = Math.max(0, Math.min(innerHeight, at.y + e.movementY));
    } else { at.x = e.clientX; at.y = e.clientY; }
    card.classList.add("peek--follow");
    frame ||= requestAnimationFrame(draw);
  }
  function leave() {
    cancelAnimationFrame(frame); frame = 0;
    card.classList.remove("peek--follow");
    for (const part of [pupils, left, right]) { part.style.removeProperty("--to-x"); part.style.removeProperty("--to-y"); }
  }
  const lifted = (/** @type {PointerEvent} */ e) => { if (e.pointerType !== "mouse") leave(); };
  const stop = new AbortController(), on = { passive: true, signal: stop.signal };
  addEventListener("pointermove", move, on); addEventListener("pointerdown", move, on);
  addEventListener("pointerup", lifted, on); addEventListener("pointercancel", leave, on);
  document.documentElement.addEventListener("pointerleave", leave, on);
  return () => { stop.abort(); leave(); };
}
