// @ts-check
// Erases all settings, so that the device is like a new one.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("reset", HTMLElement);
const form = get("reset-form", HTMLFormElement);
/** The system answers before it restarts. */
const TIME = 90000;

/** @param {boolean} decides whether this user is an administrator */
export async function showReset(decides) {
  form.reset();
  get("reset-part", HTMLDetailsElement).open = false;
  if (!decides) return void (section.hidden = true);
  const r = await call("GET", "/api/reset");
  section.hidden = !r.ok || !r.data.possible;
  get("reset-left", HTMLElement).hidden = !r.data?.unfinished;
}

/** Returns what is wrong, or nothing. @param {string} password */
export async function eraseSettings(password) {
  const images = get("reset-images", HTMLInputElement).checked;
  const r = await call("POST", "/api/reset", { images, password }, TIME);
  if (r.error === "system") return "Nothing was erased, because the device is busy, perhaps with an update. The log of the device says why.";
  return r.ok ? "" : problem(r, "The password is not right.");
}
