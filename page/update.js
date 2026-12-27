// @ts-check
// The versions on the device, updates, and the way back.

import { call, problem } from "./api.js";
import { get } from "./dom.js";
import { linkTo, look } from "./releases.js";

/** How long a restart may take before we say that something is wrong: of the server, and of the whole device. The device needs two when a
 * new system does not start. */
const RESTART = { server: 90000, system: 300000 };
/** What this browser remembers: the last problem that it has shown. */
const SHOWN = "gluur-shown";

/** @param {string} id */
const part = (id) => get(id, HTMLElement);
/** @type {import("./releases.js").Device & Record<string, any>} */
let device = { board: "", version: "", system: null };

/** Some browsers refuse to store anything. Then nothing is remembered. @param {string} name @param {string | null} [value] a new one */
function kept(name, value) {
  try {
    if (value === null) localStorage.removeItem(name);
    else if (value !== undefined) localStorage.setItem(name, value);
    return localStorage.getItem(name);
  } catch {
    return null;
  }
}

/**
 * What an update says about itself, only to explain it. The device checks everything.
 * @param {File} file
 * @returns {Promise<{ version: string, system: string | null, boards: string[] } | null>}
 */
async function read(file) {
  const start = new TextEncoder().encode("GLUUR UPDATE 1\n");
  const head = new Uint8Array(await file.slice(0, 80000).arrayBuffer());
  const at = start.length + 4 + 96;
  if (head.length < at || start.some((b, i) => head[i] !== b)) return null;
  const length = new DataView(head.buffer).getUint32(start.length);
  const text = new TextDecoder().decode(head.subarray(at, at + length)).split("[[")[0];
  /** @param {string} name */
  const word = (name) => new RegExp(`^${name} = "([0-9A-Za-z.+-]{1,64})"$`, "m").exec(text)?.[1] ?? null;
  const version = word("version");
  const boards = [...(/^boards = \[(.*)\]$/m.exec(text)?.[1] ?? "").matchAll(/"([a-z0-9-]+)"/g)].map((m) => m[1]);
  return version === null ? null : { version, system: word("system"), boards };
}

/** Explains the chosen file. Returns the text of a problem, or nothing. */
export async function explain() {
  const file = get("update-file", HTMLInputElement).files?.[0];
  const text = part("update-about");
  text.textContent = "";
  text.hidden = true;
  if (!file) return "";
  const u = await read(file).catch(() => null);
  if (!u) return "This file is not an update for Gluur.";
  if (!u.boards.includes(device.board)) return `This update is for ${u.boards.join(", ") || "another device"}, and this device is ${device.board}.`;
  if (u.system && !device.system) return "This update replaces the whole system. This device can only get a new version of the server.";
  text.textContent = u.system
    ? `This is system ${u.system}, with version ${u.version} of the server. The device restarts: picture, keyboard and mouse are gone for about a minute. The computer keeps running. Log in within 10 minutes afterwards, or the old system comes back.`
    : `This is version ${u.version} of the server. The device does not restart, only the server does: picture, keyboard and mouse are gone for some seconds. The computer keeps running. Log in within 10 minutes afterwards, or the old version comes back.`;
  text.hidden = false;
  return "";
}

/** @param {string} text empty: nothing is going on @param {number} [share] of 1, if it is known */
function step(text, share) {
  const bar = get("update-bar", HTMLProgressElement);
  part("update-step").textContent = text;
  bar.hidden = !text;
  if (share === undefined) bar.removeAttribute("value");
  else bar.value = share;
}

/**
 * `fetch` does not say how much it has sent.
 * @param {string} permit
 * @param {File} file
 * @returns {Promise<import("./api.js").Reply>}
 */
function send(permit, file) {
  return new Promise((done) => {
    const r = new XMLHttpRequest();
    const failed = () => done({ ok: false, data: {}, error: "offline", seconds: 0 });
    r.open("PUT", "/api/update");
    r.setRequestHeader("Content-Type", "application/octet-stream");
    r.setRequestHeader("Update-Permit", permit);
    r.timeout = 3600000;
    r.upload.onprogress = (e) => step("Sending the update\u2026", e.loaded / e.total);
    r.upload.onload = () => step("The device checks what it has stored\u2026");
    r.onload = () => {
      let data = {};
      try {
        data = JSON.parse(r.responseText);
      } catch { /* It has no more to say than its number. */ }
      const ok = r.status === 200;
      done({ ok, data, error: ok ? "" : /** @type {any} */ (data).error || "other", seconds: 0 });
    };
    r.onerror = failed;
    r.ontimeout = failed;
    r.onabort = failed;
    r.send(file);
  });
}

/** Why a system did not stay. @param {string} version @param {string} why */
function reason(version, why) {
  switch (why) {
    case "never": return `System ${version} was not started. The power was gone, or the card could not store that it should start. Install it again.`;
    case "storage": return `System ${version} worked, but the card could not store that, so this one came back. The card may be worn out.`;
    case "wrong": return `The update for system ${version} had another system in it, so this one came back. Tell the makers of Gluur.`;
    case "start": return `System ${version} did not start, so this one came back.`;
    case "restart": return `The device restarted before anybody used system ${version}, so this one came back.`;
    case "unused": return `Nobody logged in to system ${version} in time, so this one came back.`;
    case "ended": return `The server in system ${version} stopped working, so this one came back.`;
    case "waits": return `System ${version} is installed, but the card could not store that it should start. The next restart of the device tries it again.`;
    default: return `System ${version} cannot be started any more, so the device uses this one. Install an update to replace it.`;
  }
}

/** What went wrong with the last updates. */
function failures() {
  const { failed, system_failed, why, system_unchosen } = device;
  const texts = [];
  if (system_failed) texts.push(reason(system_failed, why));
  else if (system_unchosen) texts.push("The system that should run cannot be started, so the device uses this one. Install an update to replace it.");
  if (failed) texts.push(`Version ${failed} did not work or was not used in time, so this version came back.`);
  return texts.join(" ");
}

const FORMS = ["update", "back", "system-back"];
/** An update is on its way to the device. Its form stays, because closing it would not stop that. */
let sending = false;

/** Shows this form, and closes the others. @param {string} name one of `FORMS`, or nothing */
export function openUpdate(name) {
  if (sending) return;
  for (const f of FORMS) {
    const form = get(f, HTMLFormElement);
    form.hidden = f !== name;
    form.reset();
    /** @type {HTMLElement} */ (form.querySelector(":scope > .problem")).textContent = "";
  }
  explain();
  for (const b of part("version").querySelectorAll("[aria-controls]")) b.setAttribute("aria-expanded", String(b.getAttribute("aria-controls") === name));
  if (!name) return;
  const form = get(name, HTMLFormElement);
  form.scrollIntoView({ block: "nearest" });
  /** @type {HTMLElement} */ (form.querySelector("input[type=file], input[type=password]")).focus({ preventScroll: true });
}
for (const b of part("version").querySelectorAll("[aria-controls]")) {
  const name = b.getAttribute("aria-controls") ?? "";
  b.addEventListener("click", () => openUpdate(part(name).hidden ? name : ""));
}
for (const b of part("version").querySelectorAll(".update-cancel")) b.addEventListener("click", () => openUpdate(""));

/** Shows the versions. @returns {Promise<import("./api.js").Reply>} */
export async function showVersion() {
  const r = await call("GET", "/api/update");
  if (!r.ok) return r;
  device = r.data;
  const { version, before, possible, damaged, system, system_before, trial } = r.data;
  part("system-row").hidden = !system;
  part("system-title").textContent = `System ${system}`;
  part("server-title").textContent = `Gluur server ${version}`;
  part("update-test-keys").hidden = !r.data.test_keys;
  const text = part("update-failed");
  text.textContent = failures();
  text.hidden = !text.textContent;
  part("update-trial").hidden = !trial;
  part("update-new").hidden = !possible;
  const never = part("update-never");
  never.hidden = possible;
  never.textContent = damaged
    ? "The storage for updates is missing or damaged, so the version of the system image runs. It may be older than the one that you installed."
    : "Updates are not set up on this device.";
  part("back-open").hidden = !before;
  part("back-open").textContent = `Go back to ${before}`;
  part("back-open").setAttribute("aria-label", `Go back to version ${before} of the Gluur server`);
  part("back-button").textContent = `Go back to version ${before}`;
  part("back-version").textContent = before;
  part("system-back-version").textContent = system_before;
  part("system-back-open").hidden = !system_before;
  part("system-back-open").textContent = `Go back to ${system_before}`;
  part("system-back-open").setAttribute("aria-label", `Go back to system ${system_before}`);
  part("system-back-button").textContent = `Go back to system ${system_before}`;
  part("look-part").hidden = !possible;
  showLook(r.data.look);
  if (!sending) {
    explain();
    step("");
  }
  return r;
}

/** Whether an update has failed that this browser has not shown yet. Each one is shown once. */
export async function hasFailed() {
  if (!(await showVersion()).ok) return false;
  const { failed, system_failed, why, system_unchosen } = device;
  const what = failures() ? [failed, system_failed, why || system_unchosen].join(" ") : null;
  if (what === kept(SHOWN)) return false;
  kept(SHOWN, what);
  return what !== null;
}

/**
 * Installs an update. Returns the text of a problem, or whether the whole device restarts now.
 * @param {File} file @param {string} password
 * @returns {Promise<{ problem: string, system: boolean }>}
 */
export async function install(file, password) {
  sending = true;
  const cancel = /** @type {HTMLButtonElement} */ (part("update").querySelector(".update-cancel"));
  cancel.disabled = true;
  const r = await bring(file, password);
  cancel.disabled = false;
  sending = false;
  return r;
}

/** @param {File} file @param {string} password @returns {Promise<{ problem: string, system: boolean }>} */
async function bring(file, password) {
  const p = await call("POST", "/api/update/permit", { password });
  if (!p.ok) return { problem: problem(p, "The password is not right."), system: false };
  // If this one goes wrong in the same way as the last one, that is news too.
  kept(SHOWN, null);
  step("Sending the update\u2026", 0);
  const r = await send(p.data.permit, file);
  step("");
  return { problem: r.ok ? "" : problem(r, "This took too long. Try again."), system: r.data.system === true };
}

/** Goes back to the version or the system before. Returns the text of a problem, or nothing. @param {string} password @param {boolean} system */
export async function goBack(password, system) {
  const r = await call("POST", "/api/update/back", { password, system });
  return r.ok ? "" : problem(r, "The password is not right.");
}

/** Waits for the restart: all sessions have ended when the device answers again. @param {boolean} system the whole device restarts */
export async function restarted(system) {
  const end = Date.now() + (system ? RESTART.system : RESTART.server);
  while (Date.now() < end) {
    await new Promise((done) => setTimeout(done, 1000));
    const r = await call("GET", "/api/state");
    if (r.ok && !r.data.signedIn) return true;
  }
  return false;
}

// ---- Looking for updates ----

/** Whether this browser has read the list itself. That is newer than what the device knows. */
let looked = false;
/** The newest version that somebody can install now. */
let newest = "";
/** The user of this page. */
let reader = "";

/** What this user has put off, in this browser. */
const put = () => `gluur-later-${reader}`;

/** @param {string} id */
export function setReader(id) {
  reader = id;
}

function showLine() {
  part("news").hidden = !newest || kept(put()) === newest;
}

/** The line goes, and the next version brings it back. */
export function later() {
  kept(put(), newest);
  showLine();
}

/** @param {string} text @param {import("./releases.js").Release[]} [found] */
function showNews(text, found = []) {
  part("look-text").textContent = text;
  const [first, second] = found;
  newest = first?.version ?? "";
  for (const id of ["settings-news", "menu-news", "update-news"]) part(id).hidden = !first;
  if (first) {
    part("news-text").textContent = part("news-title").textContent = `Version ${newest} is available.`;
    part("news-about").textContent = first.kind === "system"
      ? `It is a new system, with version ${first.server} of the server.`
      : "It is a new version of the server. The device does not restart for it.";
    get("news-get", HTMLAnchorElement).href = first.link;
  }
  part("news-more").hidden = !second;
  if (second) {
    get("news-server", HTMLAnchorElement).href = second.link;
    part("news-server").textContent = `version ${second.version} of the server`;
  }
  showLine();
}

/** Reads the list of updates now. */
export async function lookNow() {
  showNews("Looking\u2026");
  try {
    const found = await look(device);
    looked = true;
    if (found) showNews(found.length ? "There is something newer, see above." : "There is nothing newer.", found);
    else showNews("There is no list of updates yet. It comes with the first release.");
  } catch {
    showNews("The list of updates cannot be read. Your browser needs a connection to the internet for that.");
  }
}

/** What the device has found by itself. @param {{ on: boolean, worked: number | null, found: any[] }} is */
function showLook(is) {
  get("look-auto", HTMLInputElement).checked = is.on;
  part("look-worked").textContent = !is.on ? "The daily look is off."
    : is.worked ? `Last looked on ${new Date(is.worked * 1000).toLocaleString()}.`
    : "The device has not read the list yet. If that does not work, it tries again after some hours.";
  if (looked) return;
  const found = is.found.map((r) => ({ ...r, link: linkTo(r.version) }));
  showNews("", found);
}

/** Asks the device whether it has found something since then. Nothing else on the page changes. */
export async function refreshNews() {
  const r = await call("GET", "/api/update");
  if (r.ok) showLook(r.data.look);
}

/** Whether the device looks by itself. Returns the text of a problem, or nothing. @param {boolean} on */
export async function setLook(on) {
  const r = await call("POST", "/api/update/look", { on });
  if (r.ok) {
    // What somebody saw before does not hide what the device finds from now on.
    looked = false;
    showLook(r.data);
  }
  return r.ok ? "" : problem(r, "");
}
