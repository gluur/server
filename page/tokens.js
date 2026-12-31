// @ts-check
// Tokens, with which programs such as Claude use the computer through the Model Context Protocol.

import { call, duration, problem } from "./api.js";
import { get } from "./dom.js";

/** @typedef {{ from: "acme" | "owner" | "device", pem: string | null, fingerprint: string | null, names: string[], more: number }} Trust */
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

/** Whether a certificate with this name is good for an address. A star stands for one part of a name. @param {string} name @param {string} host */
export function isFor(name, host) {
  const here = host.replace(/^\[|\]$/g, "").toLowerCase();
  name = name.toLowerCase();
  return name === here || (name.startsWith("*.") && here.includes(".") && name.slice(1) === here.slice(here.indexOf(".")));
}

/** What Claude Code has to trust. @param {Trust} trust */
function showTrust({ from, pem, fingerprint, names, more }) {
  const what = {
    device: "This device made its own certificate, and Claude Code does not know it. Do these steps once on each computer with Claude Code.",
    acme: pem ? "The certificate of this device is from your ACME server. This is the root certificate of that server. Do these steps once on each computer with Claude Code."
      : "The certificate of this device is from your ACME server. That server signs with another root certificate than its own, and this device does not have it. Get it from the server, and do these steps with it.",
    owner: pem ? "You gave this device its certificate. Nobody else signed it, so Claude Code does not know it. Do these steps once on each computer with Claude Code."
      : "You gave this device its certificate. If it is from a public authority, there is nothing to do. If it is from your own authority, do these steps with the root certificate of that authority.",
  };
  const again = {
    device: "When this device makes a new certificate, for example for another name, do the steps again. If you have an ACME server of your own, the device can get its certificates there. Then trust the root certificate of that server, and a new certificate needs no new steps.",
    acme: "New certificates need no new steps, as long as the server signs with the same root certificate.",
    owner: pem ? "When you give this device another certificate, do the steps again." : "New certificates from the same authority need no new steps.",
  };
  get("trust-what", HTMLElement).textContent = what[from];
  get("trust-again", HTMLElement).textContent = again[from];
  get("trust-file", HTMLElement).hidden = get("trust-compare", HTMLElement).hidden = !pem;
  get("trust-save", HTMLElement).textContent = pem ? "Save the file where it can stay, for example in your home folder."
    : "Save that root certificate as a PEM file where it can stay, for example as gluur.pem in your home folder.";
  // Without a request of its own: a browser may refuse to save files from a device whose certificate it does not trust.
  get("trust-get", HTMLAnchorElement).href = `data:application/x-pem-file,${encodeURIComponent(pem ?? "")}`;
  // A new line begins only after a colon, and copying gives exactly the fingerprint.
  const pairs = (fingerprint ?? "").split(/(?<=:)/);
  get("trust-print", HTMLElement).replaceChildren(...pairs.flatMap((pair) => [pair, document.createElement("wbr")]));
  const wrong = !more && !names.some((n) => isFor(n, location.hostname));
  const name = get("trust-name", HTMLElement);
  name.hidden = !wrong;
  name.textContent = wrong ? `This certificate is not for ${location.hostname}, so Claude Code cannot use that address. ${names.length ? `Use one of these in the command: ${names.join(", ")}.` : "It is for no name at all."}` : "";
  get("token-trust", HTMLElement).hidden = !pem;
}

/** @param {boolean} decides whether this user may let programs in */
export async function showTokens(decides) {
  const r = await call("GET", "/api/tokens");
  wrong.textContent = r.ok ? "" : problem(r, "");
  if (!r.ok) return;
  /** @type {{ on: boolean, time: number, tokens: Token[], trust: Trust }} */
  const { on, time, tokens, trust } = r.data;
  showTrust(trust);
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
  if (!get("token-trust", HTMLElement).hidden) get("trust", HTMLDetailsElement).open = true;
  fresh.scrollIntoView({ block: "nearest" });
  return "";
}

get("token-done", HTMLButtonElement).addEventListener("click", closeToken);
get("token-new", HTMLButtonElement).addEventListener("click", () => openForm(form.hidden));
get("token-cancel", HTMLButtonElement).addEventListener("click", () => openForm(false));
get("token-gone-cancel", HTMLButtonElement).addEventListener("click", () => { gone.hidden = true; });
