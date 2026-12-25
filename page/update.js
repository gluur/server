// @ts-check
// The version of the device, updates, and the way back.

import { call, problem } from "./api.js";
import { get } from "./dom.js";

/** How long the restart may take before we say that something is wrong. */
const RESTART = 90000;

/**
 * @param {string} permit
 * @param {File} file
 * @returns {Promise<import("./api.js").Reply>}
 */
async function send(permit, file) {
  try {
    const headers = { "Content-Type": "application/octet-stream", "Update-Permit": permit };
    const r = await fetch("/api/update", { method: "PUT", headers, body: file, signal: AbortSignal.timeout(900000) });
    const data = await r.json().catch(() => ({}));
    return { ok: r.ok, data, error: r.ok ? "" : data.error || "other", seconds: 0 };
  } catch {
    return { ok: false, data: {}, error: "offline", seconds: 0 };
  }
}

/** Shows the version. @returns {Promise<import("./api.js").Reply>} */
export async function showVersion() {
  const r = await call("GET", "/api/update");
  if (!r.ok) return r;
  const { version, before, failed, possible, damaged } = r.data;
  get("update-version", HTMLElement).textContent = `This device runs version ${version}.`;
  const text = get("update-failed", HTMLElement);
  text.textContent = failed ? `Version ${failed} did not work or was not used in time, so this version came back.` : "";
  text.hidden = !failed;
  get("update-part", HTMLElement).hidden = !possible;
  const never = get("update-never", HTMLElement);
  never.hidden = possible;
  never.textContent = damaged
    ? "The storage for updates is missing or damaged, so the version of the system image runs. It may be older than the one that you installed."
    : "Updates are not set up on this device.";
  get("back-part", HTMLElement).hidden = !before;
  get("back-button", HTMLElement).textContent = `Go back to version ${before}`;
  return r;
}

/** Installs an update. Returns the text of a problem, or nothing. @param {File} file @param {string} password */
export async function install(file, password) {
  const p = await call("POST", "/api/update/permit", { password });
  if (!p.ok) return problem(p, "The password is not right.");
  const r = await send(p.data.permit, file);
  return r.ok ? "" : problem(r, "This took too long. Try again.");
}

/** Goes back to the version before. Returns the text of a problem, or nothing. @param {string} password */
export async function goBack(password) {
  const r = await call("POST", "/api/update/back", { password });
  return r.ok ? "" : problem(r, "The password is not right.");
}

/** Waits for the restart: all sessions have ended when the device answers again. */
export async function restarted() {
  const end = Date.now() + RESTART;
  while (Date.now() < end) {
    await new Promise((done) => setTimeout(done, 1000));
    const r = await call("GET", "/api/state");
    if (r.ok && !r.data.signedIn) return true;
  }
  return false;
}
