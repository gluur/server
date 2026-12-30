// @ts-check
// Keyboard, mouse and touch, sent as the state of a USB keyboard and an absolute mouse. A captured mouse is sent as a relative one.

import { KEYS, MODIFIERS, letter } from "./keys.js";

const MAX = 32767;
/** Say again this often which modifiers and mouse buttons are down. After 3 seconds without it the device lets go of them, and a weak network can be silent for 2. */
const REPEAT = 500;
// A key that is down is said again this often, with the time it has been down. When that stops, or does not prove that the key is really held, the
// device lets go of it before the attached computer repeats it.
const BEAT = 50;
/** From 180 ms on a key counts as held, and the device waits for that report. */
const HELD = 185;
const LONG_PRESS = 500;
const TAP_MOVES = 10;

export class InputSender {
  /**
   * @param {HTMLElement} stage
   * @param {(data: Uint8Array) => void} send
   * @param {() => { width: number, height: number }} size the size of the picture
   * @param {() => void} leave called when the person wants the keyboard back
   */
  constructor(stage, send, size, leave) {
    this.stage = stage;
    this.send = send;
    this.size = size;
    this.leave = leave;
    this.modifiers = 0;
    /** Modifiers for the next key only, from the panel. */
    this.hold = 0;
    /** @type {(hold: number) => void} */
    this.onhold = () => {};
    /** Modifiers of the keyboard on the screen. They are down on the computer until the next key goes up, or until they are pressed again. */
    this.latched = 0;
    /** @type {(latched: number) => void} */
    this.onlatch = () => {};
    /** @type {string[]} */
    this.down = [];
    /** When each of them went down, on our own clock. @type {Map<string, number>} */
    this.since = new Map();
    this.clock = 0;
    this.looked = 0;
    this.beat = 0;
    this.buttons = 0;
    /** Mouse buttons that were let go of here, but maybe not by the person. They count again when they were up: what was dragged is dropped. */
    this.lost = 0;
    this.x = MAX >> 1;
    this.y = MAX >> 1;
    /** The place that was sent last. */
    this.sent = "";
    this.wheel = 0;
    /** Movement of a captured mouse that was not sent yet. */
    this.dx = 0;
    this.dy = 0;
    this.captured = false;
    this.pending = false;
    /** @type {Map<number, { x: number, y: number, startX: number, startY: number }>} */
    this.touches = new Map();
    this.tap = false;
    this.longPress = 0;

    stage.addEventListener("keydown", (e) => this.key(e, true));
    stage.addEventListener("keyup", (e) => this.key(e, false));
    stage.addEventListener("blur", () => this.release());
    window.addEventListener("blur", () => this.release());
    document.addEventListener("visibilitychange", () => { if (document.hidden) this.release(); });
    stage.addEventListener("contextmenu", (e) => e.preventDefault());
    stage.addEventListener("wheel", (e) => this.scroll(e), { passive: false });
    for (const name of /** @type {const} */ (["pointerdown", "pointermove", "pointerup", "pointercancel"])) {
      stage.addEventListener(name, (e) => {
        if (e.target instanceof HTMLButtonElement) return;
        if (e.pointerType === "touch") this.touch(e);
        else this.mouse(e);
      });
    }
    document.addEventListener("pointerlockchange", () => {
      this.release();
      this.captured = document.pointerLockElement === stage;
      this.dx = this.dy = 0;
    });
    setInterval(() => {
      if (!this.down.length && (this.modifiers || this.latched)) this.report();
      if (this.buttons) this.move();
    }, REPEAT);
  }

  async capture() {
    await this.stage.requestPointerLock();
  }

  release() {
    if (this.down.length || this.modifiers || this.latched || this.buttons) this.send(Uint8Array.of(3));
    this.forget();
  }

  /** Another page has control now, and the device let go of everything. */
  forget() {
    this.down = [];
    this.modifiers = 0;
    this.lost |= this.buttons;
    this.buttons = 0;
    this.sent = "";
    this.unlatch();
  }

  unlatch() {
    if (this.latched) this.onlatch(this.latched = 0);
  }

  /**
   * The time in milliseconds. When this page was held up, or the computer slept, only a part of that counts: a key that went up meanwhile must not
   * look as if somebody held it.
   */
  time() {
    const now = performance.now();
    this.clock += Math.max(0, Math.min(now - this.looked, 2 * BEAT));
    this.looked = now;
    return this.clock;
  }

  /** @param {string} code @param {boolean} down */
  put(code, down) {
    this.down = this.down.filter((c) => c !== code);
    if (!down) return;
    this.down.push(code);
    this.since.set(code, this.time());
  }

  /** A modifier of the keyboard on the screen. @param {number} bit */
  latch(bit) {
    this.onlatch(this.latched ^= bit);
    this.report();
  }

  /** Any other key of it. @param {string} code @param {boolean} down */
  screenKey(code, down) {
    // It may have been let go in between, for example because somebody else has control now.
    if (!down && !this.down.includes(code)) return;
    this.put(code, down);
    this.report();
    if (down) return;
    this.useHold();
    if (!this.latched) return;
    this.unlatch();
    this.report();
  }

  /** Sends the keys that are down now, and again as long as they are. */
  report() {
    clearTimeout(this.beat);
    const now = this.time();
    const down = this.down.slice(0, 6);
    const ages = down.map((code) => now - (this.since.get(code) ?? now));
    this.keyboard(this.modifiers | this.latched | (down.length ? this.hold : 0), down.map((code) => KEYS[code]), ages);
    if (!down.length) return;
    const wait = Math.min(BEAT, ...ages.filter((age) => age < HELD).map((age) => Math.ceil(HELD - age)));
    this.beat = setTimeout(() => { if (this.down.length) this.report(); }, wait);
  }

  /** @param {number} modifiers @param {number[]} keys @param {number[]} [ages] for how many milliseconds each key has been down. It is sent in steps of 4 */
  keyboard(modifiers, keys, ages = []) {
    const data = new Uint8Array(14);
    data[0] = 7;
    data[1] = modifiers;
    data.set(keys, 2);
    data.set(ages.map((age) => Math.min(age / 4, 255)), 8);
    this.send(data);
  }

  /** Presses and releases a key. @param {number} modifiers @param {number} key 0 for the modifiers alone */
  press(modifiers, key) {
    this.keyboard(modifiers | this.hold, key ? [key] : []);
    this.keyboard(0, []);
    this.useHold();
  }

  useHold() {
    if (this.hold) this.onhold(this.hold = 0);
  }

  /** @param {string} text */
  type(text) {
    for (const c of text) {
      const k = letter(c);
      if (k) this.press(k[0], k[1]);
    }
  }

  /**
   * Lets go of modifiers that nobody holds any more. The browser does not hear of each key that goes up: macOS keeps those of its own shortcuts,
   * like that for a picture of the screen. But each event says what is held. @param {KeyboardEvent | MouseEvent} e
   * @param {number} [own] the key of this event, which is handled after this
   */
  sync(e, own = 0) {
    const { ControlLeft, ControlRight, ShiftLeft, ShiftRight, AltLeft, AltRight, MetaLeft, MetaRight } = MODIFIERS;
    let gone = 0;
    if (!e.ctrlKey) gone |= ControlLeft | ControlRight;
    if (!e.shiftKey) gone |= ShiftLeft | ShiftRight;
    // AltGr can be a key of its own, and then it is no Alt.
    if (!e.altKey) gone |= AltLeft | (e.getModifierState("AltGraph") ? 0 : AltRight);
    if (!e.metaKey) gone |= MetaLeft | MetaRight;
    gone &= this.modifiers & ~own;
    if (!gone) return;
    this.modifiers &= ~gone;
    // As when that key goes up.
    if (gone & (MetaLeft | MetaRight)) this.down = [];
    this.report();
  }

  /** @param {KeyboardEvent} e @param {boolean} down */
  key(e, down) {
    if (e.isComposing) return;
    e.preventDefault();
    this.sync(e, MODIFIERS[e.code]);
    if (down && e.code === "KeyK" && e.ctrlKey && e.altKey && e.shiftKey) {
      this.release();
      this.leave();
      return;
    }
    // The attached computer repeats keys by itself.
    if (e.repeat) return;
    const bit = MODIFIERS[e.code];
    if (bit) {
      this.modifiers = down ? this.modifiers | bit : this.modifiers & ~bit;
      // Windows reports AltGr as Ctrl and Alt together.
      if (down && e.code === "AltRight" && e.getModifierState("AltGraph")) this.modifiers &= ~MODIFIERS.ControlLeft;
      // macOS does not tell when keys are let go while Cmd is down.
      if (!down && e.code.startsWith("Meta")) this.down = [];
    } else if (e.code in KEYS) {
      this.put(e.code, down);
      // macOS reports Caps Lock as "down" when it goes on and as "up" when it goes off.
      if (e.code === "CapsLock" && /Mac/.test(navigator.platform)) {
        this.put(e.code, false);
        this.press(0, KEYS.CapsLock);
        return;
      }
    } else {
      return;
    }
    this.report();
    if (!down && !bit) this.useHold();
  }

  /** From a place in the window to a place on the screen. @param {{ clientX: number, clientY: number }} e */
  aim(e) {
    const box = this.stage.getBoundingClientRect();
    // Without a picture the whole place is the screen: a mouse can wake a computer.
    const size = this.size();
    const { width, height } = size.width && size.height ? size : box;
    if (!width || !height) return false;
    const scale = Math.min(box.width / width, box.height / height);
    const place = (/** @type {number} */ at, /** @type {number} */ start, /** @type {number} */ room, /** @type {number} */ size) => {
      const part = (at - start - (room - size * scale) / 2) / (size * scale);
      return Math.round(Math.min(1, Math.max(0, part)) * MAX);
    };
    this.x = place(e.clientX, box.left, box.width, width);
    this.y = place(e.clientY, box.top, box.height, height);
    return true;
  }

  move(wheel = 0) {
    this.pending = false;
    if (this.captured) return this.step(wheel);
    this.sent = `${this.x} ${this.y}`;
    const data = new DataView(new ArrayBuffer(7));
    data.setUint8(0, 2);
    data.setUint8(1, this.buttons);
    data.setUint16(2, this.x, true);
    data.setUint16(4, this.y, true);
    data.setInt8(6, wheel);
    this.send(new Uint8Array(data.buffer));
  }

  /** Sends how far a captured mouse went, in as many steps as that needs. @param {number} wheel */
  step(wheel) {
    do {
      const [dx, dy] = [this.dx, this.dy].map((d) => Math.max(-127, Math.min(127, Math.trunc(d))));
      this.dx -= dx;
      this.dy -= dy;
      this.send(new Uint8Array(Int8Array.of(5, this.buttons, dx, dy, wheel).buffer));
      wheel = 0;
    } while (Math.abs(this.dx) >= 1 || Math.abs(this.dy) >= 1);
  }

  /** Whether the mouse is at another place than the attached computer knows. */
  moved() {
    return this.captured ? Math.abs(this.dx) >= 1 || Math.abs(this.dy) >= 1 : this.sent !== `${this.x} ${this.y}`;
  }

  /**
   * Sends the position at most once per picture of this browser. Browsers also report a mouse that lies still, when something under it changes. The
   * attached computer must not hear of that: it would never go to sleep.
   */
  soon() {
    if (this.pending || !this.moved()) return;
    this.pending = true;
    requestAnimationFrame(() => { if (this.pending) this.move(); });
  }

  /** @param {PointerEvent} e */
  mouse(e) {
    this.sync(e);
    if (e.type === "pointerdown") {
      e.preventDefault();
      // The first button that goes down, so none was.
      this.lost = 0;
      this.stage.focus();
      if (!this.captured) try { this.stage.setPointerCapture(e.pointerId); } catch { /* it is gone already */ }
    }
    if (this.captured) {
      this.dx += e.movementX;
      this.dy += e.movementY;
    } else if (!this.aim(e)) {
      return;
    }
    // The browser and USB number the buttons in the same way: left, right, middle, back, forward.
    const down = e.type === "pointercancel" ? 0 : e.buttons & 0x1f;
    this.lost &= down;
    const buttons = down & ~this.lost;
    if (buttons === this.buttons) return this.soon();
    this.buttons = buttons;
    this.move();
    // As with a key: Ctrl and a click.
    if (buttons || !this.latched) return;
    this.unlatch();
    this.report();
  }

  /** @param {WheelEvent} e */
  scroll(e) {
    e.preventDefault();
    this.sync(e);
    this.turn(e.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? e.deltaY / 100 : e.deltaY / 3);
  }

  /** Whole wheel steps are sent, the rest is kept. Down is positive here and negative for USB. @param {number} steps */
  turn(steps) {
    this.wheel += steps;
    const whole = Math.max(-127, Math.min(127, Math.trunc(this.wheel)));
    if (!whole) return;
    this.wheel -= whole;
    this.move(-whole);
  }

  /** @param {number} button */
  click(button) {
    this.buttons = button;
    this.move();
    this.buttons = 0;
    this.move();
  }

  /** One finger moves the pointer, a tap clicks, a long press is the right button, two fingers scroll. @param {PointerEvent} e */
  touch(e) {
    e.preventDefault();
    const t = this.touches.get(e.pointerId);
    if (e.type === "pointerdown") {
      this.touches.set(e.pointerId, { x: e.clientX, y: e.clientY, startX: e.clientX, startY: e.clientY });
      this.tap = this.touches.size === 1;
      clearTimeout(this.longPress);
      if (!this.aim(e) || !this.tap) return;
      this.longPress = setTimeout(() => {
        if (!this.tap) return;
        this.tap = false;
        navigator.vibrate?.(20);
        this.click(2);
      }, LONG_PRESS);
      return;
    }
    if (!t) return;
    if (e.type === "pointermove") {
      const step = (t.y - e.clientY) / this.touches.size;
      t.x = e.clientX;
      t.y = e.clientY;
      if (Math.hypot(t.x - t.startX, t.y - t.startY) > TAP_MOVES) this.tap = false;
      if (this.touches.size === 2) this.turn(step / 20);
      else if (!this.tap && this.aim(e)) this.soon();
      return;
    }
    clearTimeout(this.longPress);
    this.touches.delete(e.pointerId);
    if (e.type === "pointerup" && this.tap && this.aim(e)) this.click(1);
    this.tap = false;
  }
}
