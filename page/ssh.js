// @ts-check
// SSH on the device, and whose password `root` has there.

import { call, problem } from "./api.js";
import { get } from "./dom.js";
import { answerPasskey, obstacle } from "./passkeys.js";

/** @typedef {{ name: string, kind: string, print: string }} SshKey */
/** @typedef {{ possible: boolean, on: boolean, keys: boolean, builtIn: boolean, damaged: boolean, list: SshKey[], root: boolean, works: boolean, first: { me: boolean, name: string } | null, passkey: boolean }} Ssh */

const section = get("ssh", HTMLElement);
const wrong = get("ssh-problem", HTMLElement);
/** The system of the device may take half a minute for each change. */
const TIME = 150000;

/** @param {Ssh} s */
function whose({ first, root, keys }) {
  if (!first) return "";
  const { me, name } = first;
  if (root) {
    return me
      ? "The password of root is your password. When you change yours under \u201cYour account\u201d, root has the new one too, and open SSH connections end."
      : `The password of root is the one of ${name}, the first administrator. When ${name} gets another password, root has the new one too, and open SSH connections end.`;
  }
  const how = me
    ? "Root has no password yet. It gets yours when you log in with your password the next time, or when you turn SSH on with it."
    : `Root has no password yet. It gets the one of ${name}, the first administrator, when ${name} logs in with the password the next time.`;
  return keys ? `${how} Until then SSH takes only keys.` : how;
}

/** What the device should do is not always what it does. @param {Ssh} s */
function state({ on, works }) {
  if (!works) return on
    ? "SSH should be on, but the device did not confirm that. If it is, this is the command:"
    : "SSH should be off, but the device did not confirm that. It may still be on.";
  return on ? "SSH is on. Type this in a terminal on your computer:" : "SSH is off.";
}

/** @param {Ssh} s */
function show(s) {
  section.hidden = !s.possible;
  if (!s.possible) return;
  get("ssh-state", HTMLElement).textContent = state(s);
  get("ssh-command", HTMLElement).textContent = `ssh root@${location.hostname.replace(/^\[|\]$/g, "")}`;
  get("ssh-command-part", HTMLElement).hidden = !s.on;
  const text = whose(s);
  get("ssh-root", HTMLElement).textContent = text;
  get("ssh-root", HTMLElement).hidden = !text;
  get("ssh-free", HTMLElement).hidden = Boolean(s.first);
  get("ssh-free-keys", HTMLElement).textContent = s.keys ? "SSH takes only keys now." : "Nobody can log in with SSH now.";
  get("ssh-on-part", HTMLElement).hidden = s.on;
  get("ssh-off", HTMLElement).hidden = !s.on && s.works;
  for (const b of section.querySelectorAll(".by-passkey")) /** @type {HTMLElement} */ (b).hidden = !s.passkey || Boolean(obstacle());
  showKeys(s);
  get("ssh-broken", HTMLElement).hidden = s.works;
}

/** @param {boolean} decides whether this user is an administrator */
export async function showSsh(decides) {
  if (!decides) return void (section.hidden = true);
  const r = await call("GET", "/api/ssh");
  wrong.textContent = r.ok ? "" : problem(r, "");
  if (r.ok) show(r.data);
}

/** @param {import("./api.js").Reply} r @param {string} failed the text when the system did not do it */
async function done(r, failed) {
  if (r.ok) {
    show(r.data);
    get("ssh-on-part", HTMLDetailsElement).open = false;
    get("ssh-free-part", HTMLDetailsElement).open = false;
    said.textContent = "";
    return "";
  }
  await showSsh(true);
  switch (r.error) {
    case "system": return failed;
    case "ssh-nobody": return "Nobody could log in: root has no password yet, and there is no key. The first administrator must log in with the password once.";
    case "gone": return "This key is no longer there.";
    case "state": return "Somebody else is the first administrator now.";
    default: return problem(r, "The password is not right.");
  }
}

const NOT_ON = "The device could not turn SSH on, so it stays off. The log of the device says why.";

/** @param {string} password */
export const sshOn = async (password) => done(await call("POST", "/api/ssh", { on: true, password }, TIME), NOT_ON);

export const sshOff = async () => done(await call("POST", "/api/ssh", { on: false }, TIME),
  "The device did not confirm that SSH is off. Restart it to be sure.");

/** @param {string} password */
export const sshTake = async (password) => done(await call("POST", "/api/ssh/root", { password }, TIME),
  "The device could not give root your password, so root has none. The log of the device says why.");

// ---- Keys ----

const said = get("ssh-key-said", HTMLElement);
const goneForm = get("ssh-key-gone", HTMLFormElement);
/** The one that somebody wants to remove. @type {SshKey | undefined} */
let going;

/** @param {string} kind */
function shownKind(kind) {
  const [, curve] = /nistp(\d+)/.exec(kind) ?? [];
  const name = kind.includes("ed25519") ? "Ed25519" : curve ? `ECDSA ${curve}` : "RSA";
  return kind.startsWith("sk-") ? `${name}, on a security key` : name;
}

/** @param {Ssh} s */
function showKeys(s) {
  get("ssh-built-in", HTMLElement).hidden = !s.builtIn;
  get("ssh-damaged", HTMLElement).hidden = !s.damaged;
  goneForm.hidden = true;
  get("ssh-none", HTMLElement).hidden = s.list.length > 0;
  const list = get("ssh-list", HTMLElement);
  list.hidden = !s.list.length;
  list.replaceChildren(...s.list.map((key) => {
    const row = /** @type {DocumentFragment} */ (get("ssh-key-row", HTMLTemplateElement).content.cloneNode(true));
    /** @param {string} what */
    const part = (what) => /** @type {HTMLElement} */ (row.querySelector(what));
    const label = key.name || "Without a title";
    part("bdi").textContent = label;
    part("pre").textContent = key.print;
    part("small").textContent = shownKind(key.kind);
    part("button").setAttribute("aria-label", `Delete the key ${label}`);
    part("button").addEventListener("click", () => {
      going = key;
      goneForm.reset();
      openForm(false);
      /** @type {HTMLElement} */ (goneForm.querySelector(".problem")).textContent = "";
      get("ssh-gone-name", HTMLElement).textContent = `\u201c${label}\u201d`;
      get("ssh-last", HTMLElement).hidden = s.root || s.builtIn || s.list.length > 1 || !s.on;
      goneForm.hidden = false;
      get("ssh-gone-password", HTMLInputElement).focus();
    });
    return row;
  }));
}

/** The form for a new key. @param {boolean} open */
function openForm(open) {
  const form = get("ssh-key", HTMLFormElement);
  form.hidden = !open;
  get("ssh-key-new", HTMLElement).setAttribute("aria-expanded", String(open));
  if (!open) return;
  said.textContent = "";
  goneForm.hidden = true;
  get("ssh-key-name", HTMLInputElement).focus();
}
get("ssh-key-new", HTMLButtonElement).addEventListener("click", () => openForm(get("ssh-key", HTMLFormElement).hidden));
get("ssh-key-cancel", HTMLButtonElement).addEventListener("click", () => {
  get("ssh-key", HTMLFormElement).reset();
  openForm(false);
});
get("ssh-gone-cancel", HTMLButtonElement).addEventListener("click", () => {
  goneForm.hidden = true;
});

const NOT_KEPT = "The device did not confirm that. Look at the list, and at the log of the device.";

/** What is wrong with the text. @param {{ line?: number, why?: string }} data */
function wrongKey({ line, why }) {
  const text = {
    none: "Paste a public key, or choose a file with one.",
    private: PRIVATE,
    options: "There is something in front of the key. Use only the key: ssh-ed25519 AAAA\u2026",
    certificate: "This is a certificate. Use the public key.",
    dsa: "This is a DSA key. They are too weak, and SSH no longer takes them.",
    damaged: "This key is not complete, or something in it was changed. Copy it again.",
    weak: "This RSA key is too short. It needs 2048 bits or more.",
    sign: "There is a sign in this line that nobody can see. Copy the key again.",
    long: "This is too much text. 32 KiB are possible.",
    title: "A title is for one key, and there are more. Leave it empty, and each keeps its own name.",
    many: "These are too many keys. 50 are possible.",
  }[why ?? ""] ?? "This is no public SSH key. It looks like this: ssh-ed25519 AAAA\u2026 me@laptop";
  return line ? `Line ${line}: ${text} Nothing was added.` : text;
}
const PRIVATE = "This is a private key. Keep it to yourself and add the file that ends in .pub.";

/** @param {object} own the password or the answer of a passkey */
async function addKeys(own) {
  const field = get("ssh-key-text", HTMLTextAreaElement);
  const files = get("ssh-key-file", HTMLInputElement);
  const file = files.files?.[0];
  if (field.value.trim() && file) return "Paste a key or choose a file, not both.";
  if (file && file.size > 32768) return wrongKey({ why: "long" });
  const text = file ? await file.text().catch(() => "") : field.value;
  // A secret does not even go to the device.
  if (/^\s*-----BEGIN.*PRIVATE KEY|^PuTTY-User-Key-File/m.test(text)) {
    field.value = files.value = "";
    return PRIVATE;
  }
  const r = await call("POST", "/api/ssh/keys", { text, name: get("ssh-key-name", HTMLInputElement).value, ...own }, TIME);
  if (r.error === "key") return wrongKey(r.data);
  const problem = await done(r, NOT_KEPT);
  if (problem) return problem;
  const { added, old } = r.data.done;
  const names = old.map((/** @type {SshKey} */ k) => `\u201c${k.name || k.print}\u201d`).join(", ");
  const there = names ? `Already there: ${names}.` : "";
  said.textContent = [added ? `${added === 1 ? "The key was" : `${added} keys were`} added.` : "Nothing was added.", there].filter(Boolean).join(" ");
  get("ssh-key", HTMLFormElement).reset();
  openForm(false);
  return "";
}

/** @param {object} own */
async function removeKey(own) {
  const problem = await done(await call("POST", "/api/ssh/keys/remove", { print: going?.print, ...own }, TIME), NOT_KEPT);
  if (!problem) said.textContent = "The key was deleted.";
  return problem;
}

/** @param {string} password */
export const sshAddKeys = (password) => addKeys({ password });
/** @param {string} password */
export const sshRemoveKey = (password) => removeKey({ password });

/** @param {string} form @param {(own: object) => Promise<string>} send */
function byPasskey(form, send) {
  const button = /** @type {HTMLButtonElement} */ (get(form, HTMLFormElement).querySelector(".by-passkey"));
  const text = /** @type {HTMLElement} */ (get(form, HTMLFormElement).querySelector(".problem"));
  button.addEventListener("click", async () => {
    text.textContent = "";
    button.disabled = true;
    const asked = await call("POST", "/api/ssh/confirm", {});
    const passkey = asked.ok ? await answerPasskey(asked.data.question) : null;
    if (!asked.ok) text.textContent = problem(asked, "");
    else if (!passkey) text.textContent = "Nothing was changed. Try again, or use the password.";
    else text.textContent = (await send({ passkey })).replace("The password is not right.", "This is not a passkey of yours. Use the password.");
    button.disabled = false;
  });
}
byPasskey("ssh-on", async (own) => done(await call("POST", "/api/ssh", { on: true, ...own }, TIME), NOT_ON));
byPasskey("ssh-key", addKeys);
byPasskey("ssh-key-gone", removeKey);
