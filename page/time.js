// @ts-check
// The clock of the device, and who sets it.
import { call, duration, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("time", HTMLElement);
const form = get("time-form", HTMLFormElement);
const automatic = get("time-automatic", HTMLInputElement);
const servers = get("time-servers", HTMLTextAreaElement);
const dhcp = get("time-dhcp", HTMLInputElement);
const wrong = /** @type {HTMLElement} */ (form.querySelector(".problem"));
/** How often the page asks the device again, and from which difference the codes for the login fail, in seconds. */
const AGAIN = 10, APART = 30;

/** So much later it is on the device than here, in milliseconds. */
let ahead = 0;
let standard = "";
let ticks = 0;

/** @param {number} at */
const say = (at) => new Date(at).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "medium" });

/** Everything but what is in the form. */
async function look() {
  const before = Date.now();
  const r = await call("GET", "/api/time");
  if (!r.ok) return null;
  ahead = r.data.now - (before + Date.now()) / 2;
  const { state, checked, server } = r.data;
  const last = checked ? ` Last checked on ${say(checked * 1000)}${server ? ` with ${server}` : ""}.` : "";
  // The system names the browser like a server.
  const browser = server === "browser";
  const from = `The time is from your browser${checked ? `, set on ${say(checked * 1000)}` : ""}.`;
  get("time-state", HTMLElement).textContent = {
    synced: browser ? from : `In step with the time servers.${last}`,
    waiting: browser ? `No answer from the time servers yet. ${from}` : `No answer from the time servers yet.${last}`,
    off: browser ? from : "Nothing sets the clock.",
  }[/** @type {string} */ (state)] ?? "The system of the device sets the clock. It cannot be changed here.";
  const apart = Math.round(Math.abs(ahead) / 1000);
  get("time-apart", HTMLElement).textContent = apart > APART
    ? `The clock of the device is ${duration(apart)} ${ahead > 0 ? "ahead of" : "behind"} the one of this computer. While that is so, login codes from an app may not work.`
    : "";
  form.hidden = !r.data.possible;
  tick();
  return r.data;
}

function tick() {
  get("time-now", HTMLElement).textContent = say(Date.now() + ahead);
}

/** @param {boolean} decides */
export async function showTime(decides) {
  section.hidden = true;
  if (!decides) return;
  const now = await look();
  if (!now) return;
  if (now.possible) {
    automatic.checked = now.automatic;
    servers.value = now.servers.join("\n");
    dhcp.checked = now.dhcp;
    standard = now.default.join("\n");
  }
  wrong.textContent = "";
  get("time-saved", HTMLElement).textContent = "";
  ticks = 0;
  section.hidden = false;
}

setInterval(() => {
  if (!section.checkVisibility()) return;
  tick();
  if (++ticks % AGAIN === 0) look();
}, 1000);

get("time-default", HTMLButtonElement).addEventListener("click", () => {
  servers.value = standard;
});

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const button = get("time-save", HTMLButtonElement);
  const names = servers.value.split(/[\s,]+/).filter(Boolean);
  wrong.textContent = get("time-saved", HTMLElement).textContent = "";
  button.disabled = true;
  const r = await call("POST", "/api/time", { automatic: automatic.checked, servers: names, dhcp: dhcp.checked }, 90000);
  button.disabled = false;
  if (!r.ok) {
    wrong.textContent = r.error === "system"
      ? "The system of the device did not take this. Gluur tries it again by itself. The log of the device says why."
      : problem(r, "");
    return;
  }
  servers.value = r.data.servers.join("\n");
  await look();
  get("time-saved", HTMLElement).textContent = "Saved.";
});
