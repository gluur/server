// @ts-check
// Passkeys: logging in with a finger, a face or a PIN. The device checks the answers; here we only pass them on.

import { call, problem } from "./api.js";

/** How long the browser waits for the person, as on the device. */
const TIME = 180000;

/** @param {ArrayBuffer | Uint8Array} data */
function encode(data) {
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  return btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

/** @param {string} text */
function decode(text) {
  const bytes = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
  return Uint8Array.from(bytes, (c) => c.charCodeAt(0));
}

/** Why passkeys cannot work here, or nothing. */
export function obstacle() {
  if (/^[\d.]+$|^\[/.test(location.hostname)) {
    return "Passkeys need a name in the address bar, such as kvm.example.org, and a certificate that your browser trusts. You opened this page with a number.";
  }
  return window.PublicKeyCredential ? "" : "This browser has no passkeys.";
}

/**
 * Makes a passkey on this phone, computer or security key.
 * @param {string} name
 * @param {string} password
 * @param {string[]} known the ids of the ones that the user has
 * @param {import("./users.js").Me} me
 * @returns {Promise<import("./api.js").Reply | string>} a string is the text of a problem
 */
export async function addPasskey(name, password, known, me) {
  const r = await call("POST", "/api/passkeys/new", { password });
  if (!r.ok) return r;
  /** @type {PublicKeyCredential} */
  let made;
  try {
    made = /** @type {PublicKeyCredential} */ (await navigator.credentials.create({
      publicKey: {
        rp: { id: location.hostname, name: "Gluur" },
        // Stays the same for a user, so that a key that keeps one for each person replaces the older one.
        user: { id: new TextEncoder().encode(me.id), name: me.name, displayName: me.name },
        challenge: decode(r.data.question),
        pubKeyCredParams: [-7, -8, -257].map((alg) => ({ type: "public-key", alg })),
        authenticatorSelection: { residentKey: "required", requireResidentKey: true, userVerification: "required" },
        excludeCredentials: known.map((id) => ({ type: "public-key", id: decode(id) })),
        attestation: "none",
        timeout: TIME,
      },
    }));
  } catch (e) {
    if (e instanceof DOMException && e.name === "InvalidStateError") return "There is already a passkey for this device.";
    return "No passkey was made. If you did not cancel it, your browser does not trust the certificate of this page.";
  }
  const answer = /** @type {AuthenticatorAttestationResponse} */ (made.response);
  const key = answer.getPublicKey();
  if (!key) return "This kind of passkey does not work here.";
  return call("POST", "/api/passkeys", {
    id: encode(made.rawId),
    name,
    client: encode(answer.clientDataJSON),
    data: encode(answer.getAuthenticatorData()),
    key: encode(key),
    algorithm: answer.getPublicKeyAlgorithm(),
  });
}

/** Lets a passkey answer a question of the device. `null`: the person did not want to, or could not. @param {string} question */
export async function answerPasskey(question) {
  /** @type {PublicKeyCredential} */
  let got;
  try {
    got = /** @type {PublicKeyCredential} */ (await navigator.credentials.get({
      publicKey: { rpId: location.hostname, challenge: decode(question), userVerification: "required", timeout: TIME },
    }));
  } catch {
    return null;
  }
  const answer = /** @type {AuthenticatorAssertionResponse} */ (got.response);
  return {
    id: encode(got.rawId),
    client: encode(answer.clientDataJSON),
    data: encode(answer.authenticatorData),
    signature: encode(answer.signature),
  };
}

/** Logs in. Returns the text of a problem, or nothing. */
export async function passkeyLogin() {
  const r = await call("POST", "/api/passkey-login/new", {});
  if (!r.ok) return problem(r, "");
  const answer = await answerPasskey(r.data.question);
  if (!answer) return "You were not logged in. Try again, or use the password.";
  const s = await call("POST", "/api/passkey-login", answer);
  return s.ok ? "" : problem(s, "This device does not know that passkey. Use the password.");
}
