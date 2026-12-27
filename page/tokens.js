// @ts-check
// Tokens, with which programs such as Claude use the computer through the Model Context Protocol.

import { call, duration, problem } from "./api.js";
import { get } from "./dom.js";

/** @typedef {{ id: string, name: string, created: number, expires: number | null, used: number | null }} Token */

const section = get("agents", HTMLElement);
const list = get("tokens", HTMLElement);
const wrong = get("tokens-problem", HTMLElement);
const fresh = get("token-fresh", HTMLElement);
const secret = get("token-secret", HTMLElement);
const command = get("token-command", HTMLElement);
const form = get("token", HTMLFormElement);
const gone = get("token-gone", HTMLFormElement);
/** @type {Token | undefined} The one that the page asks about. */
let going;

/** @param {import("./api.js").Reply} r */
function told(r) {
  switch (r.error) {
    case "users": return "There are too many tokens. Delete one first.";
    case "taken": return "You already have a token with this name.";
    case "user-name": return "This name cannot be used. Use at most 32 letters, digits, spaces and . _ - @.";
    case "clock": return "The clock of the device is wrong, so it cannot make a token that ends. The device gets the time from the internet.";
    case "gone": return "This token is no longer there.";
    default: return problem(r, "The password is not right.");
  }
}

/** Forgets the token that nobody should see later. */
export function closeToken() {
  secret.textContent = command.textContent = "";
  fresh.hidden = true;
}

/** The form for a new token. @param {boolean} open */
function openForm(open) {
  gone.hidden = true;
  form.hidden = !open;
  form.reset();
  /** @type {HTMLElement} */ (form.querySelector(".problem")).textContent = "";
  get("token-new", HTMLElement).setAttribute("aria-expanded", String(open));
  if (open) get("token-name", HTMLInputElement).focus();
}

/** @param {Token} t @param {number} time of the device */
function row(t, time) {
  const made = /** @type {DocumentFragment} */ (get("token-row", HTMLTemplateElement).content.cloneNode(true));
  /** @param {string} what */
  const piece = (what) => /** @type {HTMLElement} */ (made.querySelector(what));
  const ended = t.expires !== null && t.expires <= time;
  const mark = ended ? "Ended" : t.used !== null && t.used < 60 ? "In use" : "";
  const end = t.expires === null ? "Never ends"
    : `${ended ? "Ended" : "Ends"} on ${new Date(t.expires * 1000).toLocaleDateString(undefined, { dateStyle: "medium" })}`;
  const used = t.used === null ? "not used since the device started" : t.used < 60 ? "used just now" : `used ${duration(t.used)} ago`;
  piece("bdi").textContent = t.name;
  piece(".mark").textContent = mark;
  piece(".mark").hidden = !mark;
  piece("small").textContent = `${end}, ${used}`;
  piece("button").setAttribute("aria-label", `Delete the token ${t.name}`);
  piece("button").addEventListener("click", () => {
    openForm(false);
    going = t;
    get("token-gone-name", HTMLElement).textContent = `\u201c${t.name}\u201d`;
    gone.hidden = false;
    get("token-gone-cancel", HTMLButtonElement).focus();
  });
  return made;
}

gone.addEventListener("submit", async (e) => {
  e.preventDefault();
  gone.hidden = true;
  if (!going) return;
  const r = await call("DELETE", `/api/tokens/${going.id}`, {});
  await showTokens(!get("agents-switch", HTMLElement).hidden);
  if (!r.ok) wrong.textContent = told(r);
});

/** @param {boolean} decides whether this user may let programs in */
export async function showTokens(decides) {
  const r = await call("GET", "/api/tokens");
  wrong.textContent = r.ok ? "" : problem(r, "");
  if (!r.ok) return;
  /** @type {{ on: boolean, time: number, tokens: Token[] }} */
  const { on, time, tokens } = r.data;
  section.hidden = !decides && !on && !tokens.length;
  get("agents-switch", HTMLElement).hidden = !decides;
  get("agents-on", HTMLElement).hidden = on;
  get("agents-off", HTMLElement).hidden = !on;
  get("agents-state", HTMLElement).textContent = on ? "Programs with a token can use this device."
    : "This is off, so no program can use this device.";
  get("token-part", HTMLElement).hidden = !on && !tokens.length;
  get("token-new", HTMLElement).hidden = !on;
  if (!on) openForm(false);
  gone.hidden = true;
  get("tokens-none", HTMLElement).hidden = tokens.length > 0;
  list.hidden = !tokens.length;
  list.replaceChildren(...tokens.map((t) => row(t, time)));
}

/** @param {boolean} on @param {string} password */
export async function letIn(on, password) {
  const r = await call("POST", "/api/mcp", on ? { on, password } : { on });
  if (!r.ok) return told(r);
  await showTokens(true);
  return "";
}

/** @param {boolean} decides */
export async function addToken(decides) {
  const days = get("token-days", HTMLSelectElement).value;
  const r = await call("POST", "/api/tokens", {
    name: get("token-name", HTMLInputElement).value.trim(),
    days: days ? Number(days) : null,
    password: get("token-password", HTMLInputElement).value,
  });
  if (!r.ok) return told(r);
  secret.textContent = r.data.token;
  command.textContent = `claude mcp add --transport http gluur ${location.origin}/mcp --header "Authorization: Bearer ${r.data.token}"`;
  fresh.hidden = false;
  openForm(false);
  await showTokens(decides);
  fresh.scrollIntoView({ block: "nearest" });
  return "";
}

get("token-done", HTMLButtonElement).addEventListener("click", closeToken);
get("token-new", HTMLButtonElement).addEventListener("click", () => openForm(form.hidden));
get("token-cancel", HTMLButtonElement).addEventListener("click", () => openForm(false));
get("token-gone-cancel", HTMLButtonElement).addEventListener("click", () => { gone.hidden = true; });
