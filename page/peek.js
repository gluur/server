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

// The eyes follow the pointer or a finger. Without one, the CSS lets them look around.
// People who asked their system for less motion get still eyes.
/** @param {HTMLElement} card @returns {() => void} */
function followPointer(card) {
  const svg = /** @type {SVGSVGElement} */ (card.querySelector(".peek__eyes"));
  const pupils = /** @type {SVGCircleElement[]} */ ([...card.querySelectorAll(".peek__pupils circle")]);
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  const at = { x: 0, y: 0 };
  let frame = 0, rest = 0;

  function draw() {
    frame = 0;
    const box = svg.getBoundingClientRect(), unit = box.width / 268;
    for (const pupil of pupils) {
      const cx = pupil.cx.baseVal.value, cy = pupil.cy.baseVal.value;
      let x = ((at.x - box.left) / unit - cx) * .16, y = ((at.y - box.top) / unit - cy) * .22;
      // Stay inside the u: straight sides at the top, a half circle at the bottom, which begins 8 below the middle of the pupil.
      x = Math.max(-18, Math.min(18, x));
      y = Math.max(-46, y);
      const low = Math.hypot(x, y - 8);
      if (y > 8 && low > 18) { x *= 18 / low; y = 8 + (y - 8) * 18 / low; }
      pupil.style.transform = `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)`;
    }
  }
  /** @param {PointerEvent} e */
  function move(e) {
    if (still.matches) return;
    clearTimeout(rest);
    // A locked pointer has no position, only movement.
    if (document.pointerLockElement) {
      at.x = Math.max(0, Math.min(innerWidth, at.x + e.movementX)); at.y = Math.max(0, Math.min(innerHeight, at.y + e.movementY));
    } else { at.x = e.clientX; at.y = e.clientY; }
    card.classList.add("peek--follow");
    frame ||= requestAnimationFrame(draw);
  }
  function leave() {
    if (!card.classList.contains("peek--follow")) return;
    cancelAnimationFrame(frame); frame = 0;
    for (const pupil of pupils) pupil.style.transform = "translate(0px, 9px)";
    clearTimeout(rest);
    rest = setTimeout(() => { card.classList.remove("peek--follow"); for (const pupil of pupils) pupil.style.transform = ""; }, 200);
  }
  const lifted = (/** @type {PointerEvent} */ e) => { if (e.pointerType !== "mouse") leave(); };
  const stop = new AbortController(), on = { passive: true, signal: stop.signal };
  addEventListener("pointermove", move, on); addEventListener("pointerdown", move, on);
  addEventListener("pointerup", lifted, on); addEventListener("pointercancel", leave, on);
  document.documentElement.addEventListener("pointerleave", leave, on);
  return () => {
    stop.abort(); clearTimeout(rest); cancelAnimationFrame(frame);
    card.classList.remove("peek--follow");
    for (const pupil of pupils) pupil.style.transform = "";
  };
}
