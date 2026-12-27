// @ts-check
// The network of the device. New settings are on trial until somebody confirms them, so that a mistake cannot lock anybody out.

import { call, duration, problem } from "./api.js";
import { get } from "./dom.js";

/** @typedef {{ address: string, prefix: number, router: string | null, dns: string[] }} Fixed */
/** @typedef {{ network: string, open: boolean, hidden: boolean, address: Fixed | null }} Radio */
/** @typedef {{ wireless: boolean, connected: boolean, hardware: string, addresses: string[], network: string | null, strength: number | null }} Link */
/** @typedef {{ network: string, strength: number, open: boolean, usable: boolean }} Station */

const section = get("network", HTMLElement);
const trial = get("network-trial", HTMLElement);
const trialText = get("network-trial-text", HTMLElement);
const elsewhere = get("network-link", HTMLAnchorElement);
const keep = get("network-keep", HTMLButtonElement);
const wrong = get("network-problem", HTMLElement);
const found = get("wifi-found", HTMLSelectElement);
const search = get("wifi-search", HTMLButtonElement);

/** What the device uses now. @type {{ wired: Fixed | null, wireless: Radio | null }} */
let now = { wired: null, wireless: null };
/** @type {Station[]} */
let stations = [];
/** The fixed address of the new settings, if they have one. */
let next = "";
/** When the old settings come back, in the time of this browser. */
let end = 0;
/** @type {ReturnType<typeof setTimeout> | undefined} */
let timer;

/** @param {string} id */
const field = (id) => get(id, HTMLInputElement);
/** @param {string} id */
const text = (id) => field(id).value.trim();

/** @param {number} dbm */
const strength = (dbm) => (dbm >= -60 ? "strong" : dbm >= -72 ? "good" : "weak");

const FORMS = ["wired", "wifi", "wifi-off"];

/** Shows this form, and closes the others. @param {string} name one of `FORMS`, or nothing */
function openForm(name) {
  for (const f of FORMS) {
    const form = get(f, HTMLFormElement);
    form.hidden = f !== name;
    form.reset();
    /** @type {HTMLElement} */ (form.querySelector(":scope > .problem")).textContent = "";
  }
  for (const b of section.querySelectorAll("[aria-controls]")) b.setAttribute("aria-expanded", String(b.getAttribute("aria-controls") === name));
  if (!name) return;
  fill("wired", now.wired);
  fill("wifi", now.wireless?.address ?? null);
  list();
  const form = get(name, HTMLFormElement);
  form.scrollIntoView({ block: "nearest" });
  /** @type {HTMLElement} */ (form.querySelector("select, input:checked, input[type=password]")).focus({ preventScroll: true });
  if (name === "wifi" && !stations.length && !search.disabled) scan();
}
export const closeNetwork = () => openForm("");

/** @param {Link} l @param {boolean} waits nothing can be changed now */
function row(l, waits) {
  const li = /** @type {DocumentFragment} */ (get(l.wireless ? "wifi-row" : "wired-row", HTMLTemplateElement).content.cloneNode(true));
  /** @param {string} what */
  const part = (what) => /** @type {HTMLElement} */ (li.querySelector(what));
  // The other addresses of IPv6 work too, but nobody types them.
  const own = l.addresses.map((a) => a.split("/")[0]).filter((a) => !a.startsWith("fe80:"));
  if (l.network) part("bdi").textContent = l.network;
  const off = l.wireless && !now.wireless && !l.connected;
  part(".mark").textContent = l.connected ? "Connected" : off ? "Off" : "Not connected";
  part(".link-address").textContent = (l.connected && own.join(", ")) || "None";
  part(".link-hardware").textContent = l.hardware;
  if (l.wireless) {
    const signal = l.connected && l.strength !== null ? strength(l.strength) : "";
    for (const e of li.querySelectorAll(".link-signal")) /** @type {HTMLElement} */ (e).hidden = !signal;
    part("dd.link-signal").textContent = signal && signal[0].toUpperCase() + signal.slice(1);
    const change = part("[aria-controls=wifi]");
    change.textContent = now.wireless ? "Change" : "Connect";
    change.setAttribute("aria-label", now.wireless ? "Change the wireless connection" : "Connect to a wireless network");
    part(".danger").hidden = !now.wireless;
  }
  part(".buttons").hidden = waits;
  for (const b of li.querySelectorAll("button")) {
    const name = b.getAttribute("aria-controls") ?? "";
    b.setAttribute("aria-expanded", String(!get(name, HTMLFormElement).hidden));
    b.addEventListener("click", () => openForm(get(name, HTMLFormElement).hidden ? name : ""));
  }
  return li;
}

/** @param {string} name the start of the names of the fields @param {Fixed | null} a */
function fill(name, a) {
  field(`${name}-fixed`).checked = Boolean(a);
  field(`${name}-auto`).checked = !a;
  field(`${name}-address`).value = a?.address ?? "";
  field(`${name}-mask`).value = a ? mask(a.prefix) : "255.255.255.0";
  field(`${name}-router`).value = a?.router ?? "";
  field(`${name}-dns`).value = a?.dns.join(" ") ?? "";
  part(name);
}

/** Shows the fields for a fixed address only when they count. @param {string} name */
function part(name) {
  const fixed = field(`${name}-fixed`).checked;
  get(`${name}-numbers`, HTMLFieldSetElement).hidden = !fixed;
  get(`${name}-numbers`, HTMLFieldSetElement).disabled = !fixed;
}

/** @param {number} prefix */
function mask(prefix) {
  const bits = "1".repeat(prefix).padEnd(32, "0");
  return [0, 8, 16, 24].map((i) => parseInt(bits.slice(i, i + 8), 2)).join(".");
}

/** The prefix of a mask like 255.255.255.0 or /24, or 0. @param {string} s */
function prefix(s) {
  for (let n = 1; n <= 30; n++) if (s === mask(n) || s.replace("/", "") === String(n)) return n;
  return 0;
}

const IP = /^\d{1,3}(\.\d{1,3}){3}$/;
const isIp = (/** @type {string} */ s) => IP.test(s) && s.split(".").every((n) => Number(n) < 256 && String(Number(n)) === n);

/** The address in the form, or the text of a problem. @param {string} name @returns {Fixed | null | string} */
function address(name) {
  if (!field(`${name}-fixed`).checked) return null;
  const router = text(`${name}-router`) || null;
  const dns = text(`${name}-dns`).split(/[\s,;]+/).filter(Boolean);
  const size = prefix(text(`${name}-mask`));
  if (!isIp(text(`${name}-address`))) return "The address must look like 192.168.1.50.";
  if (!size) return "The network mask must look like 255.255.255.0.";
  if (router && !isIp(router)) return "The router must look like 192.168.1.1.";
  if (dns.length > 3 || !dns.every(isIp)) return "Enter up to three DNS servers like 9.9.9.9, with spaces between them.";
  return { address: text(`${name}-address`), prefix: size, router, dns };
}

/** @param {any} data what the device says */
function show(data) {
  section.hidden = !data.possible;
  if (!data.possible) return;
  now = { wired: data.wired, wireless: data.wireless };
  const waits = data.phase !== "stored";
  if (waits) closeNetwork();
  get("network-links", HTMLElement).replaceChildren(...data.links.map((/** @type {Link} */ l) => row(l, waits)));
  const back = get("network-back", HTMLElement);
  back.hidden = !data.cameBack || waits;
  trial.hidden = !waits;
  keep.hidden = data.phase !== "trial";
  elsewhere.hidden = true;
  if (data.phase === "soon") trialText.textContent = "The device changes to the new settings\u2026";
  if (data.phase === "trial") {
    end = Date.now() + data.seconds * 1000;
    trialText.textContent = `The device uses the new settings now. Check above that they work, then keep them. Otherwise the old ones come back in ${duration(data.seconds)}.`;
  }
}

/** The device went away with its old address. */
function away() {
  trial.hidden = false;
  keep.hidden = true;
  elsewhere.hidden = !next;
  if (next) {
    const port = location.port ? `:${location.port}` : "";
    elsewhere.href = `https://${next}${port}/`;
    elsewhere.textContent = elsewhere.href;
  }
  const where = next ? "Open its new address, log in and choose \u201cKeep these settings\u201d:" : "It may have another address now. Look it up in your router, log in there and choose \u201cKeep these settings\u201d.";
  trialText.textContent = `The device does not answer here any more. ${where} Otherwise the old settings come back by themselves within ${duration(Math.max(60, (end - Date.now()) / 1000))}.`;
}

/** Shows the network, and looks again while something changes. @returns {Promise<string>} the phase */
export async function showNetwork() {
  clearTimeout(timer);
  const waited = !trial.hidden;
  const r = await call("GET", "/api/network");
  wrong.textContent = "";
  if (r.ok) show(r.data);
  else if (waited && r.error === "offline") away();
  else if (!section.hidden) wrong.textContent = problem(r, "");
  if (waited && trial.hidden) fillNetwork();
  const waits = !trial.hidden && r.error !== "login";
  if (waits) timer = setTimeout(showNetwork, 2000);
  return r.ok && r.data.possible ? r.data.phase : "";
}

/** The forms begin with what the device uses. */
export function fillNetwork() {
  fill("wired", now.wired);
  fill("wifi", now.wireless?.address ?? null);
  stations = [];
  list();
}

/** @param {Fixed | null} wired @param {(Radio & { secret: string | null }) | null} wireless @param {string} password */
async function send(wired, wireless, password) {
  const r = await call("POST", "/api/network", { password, wired, wireless });
  if (!r.ok) return problem(r, "The password is not right.");
  const old = now;
  /** @param {Fixed | null | undefined} a @param {Fixed | null | undefined} b */
  const changed = (a, b) => (a && a.address !== b?.address ? a.address : "");
  next = changed(wired, old.wired) || changed(wireless?.address, old.wireless?.address);
  // Until the device says how long it is.
  end = Date.now() + 300000;
  show(r.data);
  timer = setTimeout(showNetwork, 2000);
  trial.scrollIntoView({ block: "nearest" });
  return "";
}

/** The wireless network as it is. The device knows its password. */
const same = () => now.wireless && { ...now.wireless, secret: null };

export function sendWired() {
  const a = address("wired");
  if (typeof a === "string") return a;
  return send(a, same(), field("wired-password").value);
}

export const sendWifiOff = () => send(now.wired, null, field("wifi-off-password").value);

export function sendWifi() {
  const a = address("wifi");
  if (typeof a === "string") return a;
  const s = stations[Number(found.value)];
  const hidden = found.value === "other";
  if (!hidden && !s) return "Choose a network.";
  // Spaces can be a part of the name.
  const network = hidden ? field("wifi-name").value : s.network;
  if (!network || new TextEncoder().encode(network).length > 32) return "The name of a network has 1 to 32 characters.";
  const secret = field("wifi-secret").value;
  const open = hidden ? !secret : s.open;
  const known = now.wireless?.network === network && !now.wireless.open;
  if (!open && !(known && !secret) && !/^[ -~]{8,63}$/.test(secret)) return "The password of a wireless network has 8 to 63 characters, without accents.";
  return send(now.wired, { network, open: open && !(hidden && known), secret: open ? null : secret || null, hidden, address: a }, field("wifi-password").value);
}

/** Shows the networks in the form. */
function list() {
  const items = stations.map((s, i) => {
    const o = document.createElement("option");
    o.value = String(i);
    const about = s.usable ? (s.open ? "open, everybody can listen" : strength(s.strength)) : "needs a user name, not possible";
    o.textContent = `${s.network} (${about})`;
    o.disabled = !s.usable;
    return o;
  });
  const other = document.createElement("option");
  other.value = "other";
  other.textContent = "Another network\u2026";
  found.replaceChildren(...items, other);
  const used = stations.findIndex((s) => s.network === now.wireless?.network && s.usable);
  found.value = used >= 0 ? String(used) : String(stations.findIndex((s) => s.usable));
  if (!found.value) found.value = "other";
  choose();
}

/** Shows only the fields that the chosen network needs. */
function choose() {
  const other = found.value === "other";
  const s = stations[Number(found.value)];
  get("wifi-name-part", HTMLElement).hidden = !other;
  field("wifi-name").required = other;
  get("wifi-secret-part", HTMLElement).hidden = Boolean(s?.open);
  const known = s && now.wireless?.network === s.network && !now.wireless.open;
  get("wifi-secret-hint", HTMLElement).textContent = known
    ? "Leave it empty to keep the one that the device has."
    : other ? "Leave it empty if the network is open." : "";
}

async function scan() {
  search.disabled = true;
  search.textContent = "Searching\u2026";
  const text = get("wifi-search-problem", HTMLElement);
  const r = await call("POST", "/api/network/scan", {});
  text.textContent = r.ok ? (r.data.length ? "" : "No network was found.") : problem(r, "");
  if (r.ok) stations = r.data;
  list();
  search.disabled = false;
  search.textContent = "Search again";
}

found.addEventListener("change", choose);
search.addEventListener("click", scan);
for (const b of section.querySelectorAll(".network-cancel")) b.addEventListener("click", closeNetwork);
for (const name of ["wired", "wifi"]) {
  for (const kind of ["auto", "fixed"]) field(`${name}-${kind}`).addEventListener("change", () => part(name));
}
keep.addEventListener("click", async () => {
  keep.disabled = true;
  const r = await call("POST", "/api/network/keep", {});
  keep.disabled = false;
  await showNetwork();
  wrong.textContent = r.ok ? "" : problem(r, "");
});
