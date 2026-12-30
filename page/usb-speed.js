// @ts-check
// How fast the keyboard, mouse and drive are for the computer at the USB port.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

const SPEEDS = /** @type {const} */ (["automatic", "fast", "compatible"]);
const section = get("usb-speed", HTMLElement);
const form = get("usb-speed-form", HTMLFormElement);
const button = get("usb-speed-save", HTMLButtonElement);
const wrong = /** @type {HTMLElement} */ (form.querySelector(".problem"));
const saved = get("usb-speed-saved", HTMLElement);
/** How often the page asks for the speed in use, in seconds. */
const AGAIN = 3;
let ticks = 0;

/** @param {typeof SPEEDS[number]} name */
const option = (name) => get(`usb-speed-${name}`, HTMLInputElement);

/** @param {number | null} mbit */
function showNow(mbit) {
  const text = mbit === null
    ? "The computer does not use the USB port now."
    : `In use now: ${mbit < 480 ? "slow" : "fast"} (${mbit} Mbit/s).`;
  const now = get("usb-speed-now", HTMLElement);
  if (now.textContent !== text) now.textContent = text;
}

/** @param {{ automatic: boolean, speed: typeof SPEEDS[number], mbit: number | null }} data */
function show(data) {
  get("usb-speed-automatic-part", HTMLElement).hidden = !data.automatic;
  option(data.speed).checked = true;
  showNow(data.mbit);
}

/** @param {boolean} decides */
export async function showUsbSpeed(decides) {
  section.hidden = true;
  if (!decides) return;
  const r = await call("GET", "/api/usb-speed");
  if (!r.ok || !r.data.possible) return;
  wrong.textContent = saved.textContent = "";
  show(r.data);
  ticks = 0;
  section.hidden = false;
}

setInterval(async () => {
  if (!section.checkVisibility() || ++ticks % AGAIN !== 0) return;
  const r = await call("GET", "/api/usb-speed");
  // Not the choice: somebody may be making one.
  if (r.ok && r.data.possible) showNow(r.data.mbit);
}, 1000);

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const speed = SPEEDS.find((s) => option(s).checked);
  wrong.textContent = saved.textContent = "";
  button.disabled = true;
  const r = await call("POST", "/api/usb-speed", { speed }, 30000);
  button.disabled = false;
  if (r.ok) {
    show(r.data);
    saved.textContent = "Saved. Keyboard, mouse and virtual drive are back in a moment.";
    return;
  }
  wrong.textContent = r.error === "system"
    ? "The device could not change the speed. The log of the device says why."
    : problem(r, "");
  const now = await call("GET", "/api/usb-speed");
  if (now.ok && now.data.possible) show(now.data);
});
