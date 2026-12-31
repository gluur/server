// @ts-check
// The certificate from an ACME server of the owner.
import { call, duration, problem } from "./api.js";
import { get } from "./dom.js";

const form = get("acme", HTMLFormElement);
const wrong = /** @type {HTMLElement} */ (form.querySelector(".problem"));
const send = get("acme-send", HTMLButtonElement);
/** To find the root certificate the device needs an answer of the server, and that can take a while. */
const TIME = 90000;
/** How often the page asks how it goes, in milliseconds. */
const AGAIN = 2000;

/** The root certificate that the person sees now, as PEM. */
let root = "";
/** Only the last one who waits for the device counts. */
let turn = 0;

/** What went wrong, in words. @param {{ why: string, text: string }} p */
function reason({ why, text }) {
  const words = {
    name: "The device cannot find the ACME server. It asks the name server of your network, which must know the name. An IP address works too.",
    network: "The ACME server does not answer. Check the address and the port.",
    root: "The certificate of the ACME server does not come from the root certificate that you chose, or it is for another name. If the server does not show its root certificate, choose it as a file.",
    clock: "The certificate of the ACME server is not valid now.",
    now: "The device does not know the right time yet, and certificates need it. Look at Time in the settings.",
    site: "There is no ACME server at this address, or it answers in a strange way. The address usually ends with /directory.",
    cut: "The ACME server ended the connection, or it took too long.",
    outside: "This server wants the number and the key of an account that you have there, or these are wrong.",
    terms: "This server has terms of service. Read them, and then agree to them here.",
    contact: "The server does not accept this e-mail address.",
    names: "The server gives no certificate for one of these names.",
    kind: "The server does not offer the proof that this device can give, TLS-ALPN-01. Turn that on at the server.",
    proof: "The server did not find this device under one of the names, or something else answers there. It must reach port 443 of the device, and its name server must know the names.",
    limit: "There were too many tries. Wait before the next one.",
    refused: "The server refused.",
    fit: "The server gave a certificate that does not fit, so the device does not use it.",
    storage: "The device could not save this. Check its storage.",
  };
  const said = words[/** @type {keyof typeof words} */ (why)] ?? "Something went wrong in the device. Its log says more.";
  return text ? `${said} (${text})` : said;
}

/** @param {number} at */
const day = (at) => new Date(at * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

/** @param {string} pem @param {string} fingerprint */
function showRoot(pem, fingerprint) {
  root = pem;
  get("acme-found", HTMLElement).hidden = !pem;
  get("acme-print", HTMLElement).textContent = fingerprint;
  send.textContent = pem ? "Get a certificate" : "Next";
}

/** How it goes with the next certificate. @param {any} now */
function showState(now) {
  const lines = [];
  if (now.on) {
    // Also while the device uses its own one: this ends the work with the server.
    get("certificate-remove", HTMLElement).hidden = false;
    get("certificate-reset-acme", HTMLElement).hidden = false;
    lines.push(`From ${now.address}, for ${now.names.join(", ")}. The device gets the next one by itself, on ${day(now.due)} at the latest.`);
    if (now.renewal) lines.push(`The last try did not work. ${reason(now.renewal)}${now.again ? ` The next try is in ${duration(now.again)}.` : ""}`);
  }
  get("acme-state", HTMLElement).textContent = lines.join(" ");
  get("acme-late", HTMLElement).textContent = now.ended
    ? "This certificate has ended. The device uses the one that it made itself until there is a new one, so browsers warn."
    : now.late ? `This certificate ends on ${day(now.until)}. After that the device uses the one that it made itself, and browsers warn.` : "";
}

/** @param {boolean} decides whether this user is an administrator */
export async function showAcme(decides) {
  turn++;
  setBusy(false);
  const now = decides ? await call("GET", "/api/acme") : null;
  get("acme-new", HTMLElement).hidden = !now?.ok;
  if (!now?.ok) {
    get("acme-state", HTMLElement).textContent = "";
    get("acme-late", HTMLElement).textContent = "";
    return acmeForm(false);
  }
  showState(now.data);
  get("acme-new", HTMLElement).textContent = now.data.on ? "Change the ACME server" : "Use an ACME server";
  if (!now.data.busy) return;
  // Somebody has loaded the page again meanwhile.
  await acmeForm(true);
  wrong.textContent = await wait();
}

/** Shows or hides the form, with what the device knows. @param {boolean} open */
export async function acmeForm(open) {
  form.hidden = !open;
  get("acme-new", HTMLElement).setAttribute("aria-expanded", String(open));
  form.reset();
  wrong.textContent = "";
  showRoot("", "");
  if (!open) return;
  get("acme-address", HTMLInputElement).focus();
  const r = await call("GET", "/api/acme");
  if (!r.ok) return;
  get("acme-names", HTMLTextAreaElement).value = (r.data.names ?? [r.data.suggested]).join("\n");
  get("acme-key-kept", HTMLElement).hidden = !r.data.outside;
  if (!r.data.on) return;
  get("acme-address", HTMLInputElement).value = r.data.address;
  get("acme-contact", HTMLInputElement).value = r.data.contact;
  get("acme-id", HTMLInputElement).value = r.data.outside ?? "";
  get("acme-terms", HTMLInputElement).checked = r.data.terms;
  showRoot(r.data.root, r.data.fingerprint);
}

/** Nothing of the form can change while the device tries it. @param {boolean} busy */
function setBusy(busy) {
  get("acme-busy", HTMLElement).hidden = !busy;
  send.disabled = busy;
}

/** Until the device has a certificate, or says why not. Returns that. */
async function wait() {
  const mine = ++turn;
  setBusy(true);
  let text = "";
  for (;;) {
    await new Promise((done) => setTimeout(done, AGAIN));
    // Another page of the settings, or another user.
    if (mine !== turn) return "";
    const r = await call("GET", "/api/acme");
    // With a new certificate this can fail until the person has accepted it. Then only loading the page again helps, and the browser says so.
    if (r.error === "offline" || r.ok && r.data.busy) continue;
    if (r.error === "login" || r.ok && r.data.worked) location.reload();
    text = r.ok ? r.data.problem ? reason(r.data.problem) : "" : problem(r, "");
    break;
  }
  setBusy(false);
  return text;
}

/** Returns what is wrong, or null: then what the person typed stays. @param {string} password */
export async function sendAcme(password) {
  /** @param {string} id */
  const text = (id) => get(id, HTMLInputElement).value.trim();
  const file = get("acme-root", HTMLInputElement).files?.[0];
  if (file && file.size > 20000) return "This file is too large for a root certificate.";
  const [id, key] = [text("acme-id"), text("acme-key")];
  const kept = !get("acme-key-kept", HTMLElement).hidden;
  if (id && !key && !kept || key && !id) return "Type both the number and the key of the account, or none of them.";
  const body = {
    address: text("acme-address"),
    names: get("acme-names", HTMLTextAreaElement).value.split(/[\s,]+/).filter(Boolean),
    contact: text("acme-contact"),
    outside: id && key ? [id, key] : null,
    root: file ? await file.text() : root || null,
    terms: get("acme-terms", HTMLInputElement).checked,
    password,
  };
  setBusy(true);
  const r = await call("POST", "/api/acme", body, TIME);
  setBusy(false);
  if (!r.ok) return problem(r, "The password is not right.");
  if (r.data.problem) return reason(r.data.problem);
  if (r.data.root) {
    showRoot(r.data.root, r.data.fingerprint);
    get("acme-found", HTMLElement).focus();
    return null;
  }
  return await wait() || null;
}

// Another server has another root certificate, and the person has not seen that one.
get("acme-address", HTMLInputElement).addEventListener("input", () => showRoot("", ""));
get("acme-root", HTMLInputElement).addEventListener("change", () => {
  showRoot("", "");
  if (get("acme-root", HTMLInputElement).files?.length) send.textContent = "Get a certificate";
});
get("acme-new", HTMLButtonElement).addEventListener("click", () => acmeForm(form.hidden));
get("acme-cancel", HTMLButtonElement).addEventListener("click", () => acmeForm(false));
