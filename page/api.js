// @ts-check
// Requests to the device.

/** @typedef {{ ok: boolean, data: any, error: string, seconds: number }} Reply */

/**
 * @param {string} method
 * @param {string} path
 * @param {object} [body]
 * @param {number} [time] how long the device may take, in milliseconds
 * @returns {Promise<Reply>}
 */
export async function call(method, path, body, time = 20000) {
  try {
    const r = await fetch(path, {
      method,
      // The device looks at the time of this computer when somebody logs in: a device without a right clock takes it then.
      headers: body ? { "Content-Type": "application/json", "X-Gluur-Now": String(Date.now()) } : {},
      body: body ? JSON.stringify(body) : undefined,
      cache: "no-store",
      signal: AbortSignal.timeout(time),
    });
    const data = await r.json().catch(() => ({}));
    return { ok: r.ok, data, error: r.ok ? "" : data.error || "other", seconds: data.seconds || 0 };
  } catch {
    return { ok: false, data: {}, error: "offline", seconds: 0 };
  }
}

/**
 * Sends a part of an image that begins at `at`.
 * @param {string} path
 * @param {Blob} part
 * @param {number} at
 * @param {AbortSignal} stop
 * @returns {Promise<Reply>}
 */
export async function sendPart(path, part, at, stop) {
  try {
    const signal = AbortSignal.any([stop, AbortSignal.timeout(300000)]);
    const headers = { "Content-Type": "application/octet-stream", "Upload-Offset": String(at) };
    const r = await fetch(path, { method: "PUT", headers, body: part, signal });
    const data = await r.json().catch(() => ({}));
    return { ok: r.ok, data, error: r.ok ? "" : data.error || "other", seconds: 0 };
  } catch {
    return { ok: false, data: {}, error: "offline", seconds: 0 };
  }
}

/**
 * What to tell the person.
 * @param {Reply} reply
 * @param {string} wrong the text for a wrong password or code
 */
export function problem(reply, wrong) {
  switch (reply.error) {
    case "wrong": return wrong;
    case "code": return "Type the code from your app.";
    case "wrong-code": return "This code is not right. Each code works only once, so wait for the next one.";
    case "other-card": return "The memory card is no longer the one that this page showed. Look again.";
    case "clock": return "The clock of the device is wrong, so codes from the app do not work now. Use a passkey or a recovery code.";
    case "wait": return `Too many wrong tries. Try again in ${duration(reply.seconds)}.`;
    case "guessed": return `Somebody tried many wrong passwords. So a new address can only try once in a while. Try again in ${duration(reply.seconds)}, or use a passkey, or log in where you logged in before.`;
    case "slow": return "The network is too slow. Try again.";
    case "busy": return "The device is busy. Try again in a moment.";
    case "unfit": return "Use at least 10 characters.";
    case "state": return "This was already done. Reload the page.";
    case "rights": return "You are not allowed to do this.";
    case "last": return "There must be another administrator first. Otherwise nobody could manage this device.";
    case "user-name": return "This name cannot be used. Use at most 32 letters, digits, spaces and . _ - @.";
    case "taken": return "There already is a user with this name.";
    case "users": return "There are too many users. Delete one first.";
    case "login": return "You are no longer logged in. Reload the page.";
    case "card": return "The settings on the card do not work, so nobody can set up this device now. Reload the page.";
    case "storage": return "The device could not save this. Check its storage.";
    case "name": return "This name cannot be used. Use letters without accents, digits, spaces and . _ - + ( ), and .iso or .img at the end.";
    case "size": return "This file is empty or too large.";
    case "many": return "There are too many images. Delete one first.";
    case "exists": return "There already is an image with this name. Delete it first.";
    case "different": return "Another file with this name was not uploaded completely. Delete that one first.";
    case "inserted": return "The computer uses this image. Eject it first.";
    case "uploading": return "An upload is going on. Try again in a moment.";
    case "gone": return "This image is no longer there.";
    case "missing": return "The storage for images is missing or damaged, so there is no virtual drive now. Everything else works.";
    case "full": return "There is not enough room on the device.";
    case "no-room": return "The system partition of the device does not have enough room for this update. Nothing was changed.";
    case "address": return "Passkeys do not work under this address.";
    case "passkeys": return "There are too many passkeys. Remove one first.";
    case "acme-address": return "This is not the address of an ACME server. It begins with https:// and usually ends with /directory.";
    case "acme-names": return "Use 1 to 10 names or IP addresses. Names with * do not work here.";
    case "acme-contact": return "This is not an e-mail address.";
    case "acme-key": return "The key of the account does not have the right form. Copy it once more.";
    case "acme-root": return "This is not one root certificate. Choose a PEM file with only that in it.";
    case "certificate": return "This does not work. Choose the certificate and its key, both as PEM files without a password.";
    case "no-updates": return "This is not possible on this device.";
    case "no-drive": return "This device cannot open its card as a USB drive.";
    case "no-usb-speed": return "The speed of the USB port cannot be changed on this device.";
    case "no-network": return "The network cannot be changed on this device.";
    case "network": return "These settings cannot work. The address and the router must be in the same network, and the router needs another address.";
    case "time-server": return "Use at most 4 names or addresses, such as pool.ntp.org or 192.0.2.1.";
    case "no-reset": return "This device cannot erase its settings by itself. Write its card anew.";
    case "no-hostname": return "The name cannot be changed on this device.";
    case "radio": return "The device has no Wi-Fi, or it does not work.";
    case "network-now": return "Other new settings are being tried, or it is too late. Look at the network again.";
    case "form": return "This file is not an update for Gluur.";
    case "signature": return "This update is not signed by the makers of Gluur, so it was not installed.";
    case "not-here": return "This device does not have that permission.";
    case "board": return "This update is for another device.";
    case "old": return "This version is not newer than the one that runs.";
    case "no-systems": return "This update replaces the whole system. This device can only get a new version of the server.";
    case "too-large": return "This system does not fit on the card of this device. Nothing was changed.";
    case "trial": return "The device has not stored yet that this system stays. Try again in a minute.";
    case "written": return "The card did not store the update correctly, so it was not started. Try again. If this happens again, the card is probably worn out: replace it.";
    case "other-version": return "This file has another version than the list says, so it was not installed.";
    case "damaged": return "This file is damaged. Download it again.";
    case "cut": return "The upload stopped too early. Try again.";
    case "offline": return "The device does not answer. Check the network.";
    default: return "Something went wrong. Reload the page and try again.";
  }
}

/** @param {number} seconds */
export function duration(seconds) {
  /** @param {number} n @param {string} unit */
  const say = (n, unit) => `${n} ${unit}${n === 1 ? "" : "s"}`;
  if (seconds < 60) return say(seconds, "second");
  if (seconds < 3600) return say(Math.round(seconds / 60), "minute");
  if (seconds < 86400) return say(Math.round(seconds / 3600), "hour");
  return say(Math.round(seconds / 86400), "day");
}
