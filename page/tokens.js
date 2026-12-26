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

/** @param {import("./api.js").Reply} r */
function told(r) {
  switch (r.error) {
    case "users": return "There are too many tokens. Remove one first.";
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

/** @param {Token} t @param {number} time of the device */
function row(t, time) {
  const li = document.createElement("li");
  const about = document.createElement("div");
  const more = document.createElement("span");
  const end = t.expires === null ? "Never ends"
    : t.expires <= time ? "Has ended"
      : `Ends on ${new Date(t.expires * 1000).toLocaleDateString()}`;
  const used = t.used === null ? "not used since the device started" : t.used < 60 ? "in use" : `used ${duration(t.used)} ago`;
  more.textContent = `${end}, ${used}`;
  about.append(t.name, more);
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = "Remove";
  b.setAttribute("aria-label", `Remove the token ${t.name}`);
  b.addEventListener("click", async () => {
    b.disabled = true;
    const r = await call("DELETE", `/api/tokens/${t.id}`, {});
    await showTokens(!get("agents-switch", HTMLElement).hidden);
    if (!r.ok) wrong.textContent = told(r);
  });
  li.append(about, b);
  return li;
}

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
  get("token-part", HTMLElement).hidden = !on;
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
  get("token-part", HTMLDetailsElement).open = false;
  await showTokens(decides);
  fresh.scrollIntoView({ block: "nearest" });
  return "";
}

get("token-done", HTMLButtonElement).addEventListener("click", closeToken);
