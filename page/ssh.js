// @ts-check
// SSH on the device, and whose password `root` has there.

import { call, problem } from "./api.js";
import { get } from "./dom.js";
import { answerPasskey, obstacle } from "./passkeys.js";

/** @typedef {{ possible: boolean, on: boolean, keys: boolean, root: boolean, works: boolean, first: { me: boolean, name: string } | null, passkey: boolean }} Ssh */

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
      ? "The password of root is your password. When you change yours under \u201cPassword\u201d, root has the new one too, and open SSH connections end."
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
  get("ssh-passkey", HTMLElement).hidden = !s.passkey || Boolean(obstacle());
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
    return "";
  }
  await showSsh(true);
  switch (r.error) {
    case "system": return failed;
    case "ssh-nobody": return "Nobody could log in: root has no password yet, and there is no key. The first administrator must log in with the password once.";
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

get("ssh-passkey", HTMLButtonElement).addEventListener("click", async () => {
  const button = get("ssh-passkey", HTMLButtonElement);
  const text = /** @type {HTMLElement} */ (get("ssh-on", HTMLFormElement).querySelector(".problem"));
  text.textContent = "";
  button.disabled = true;
  const asked = await call("POST", "/api/ssh/confirm", {});
  const passkey = asked.ok ? await answerPasskey(asked.data.question) : null;
  if (!asked.ok) text.textContent = problem(asked, "");
  else if (!passkey) text.textContent = "Nothing was changed. Try again, or use the password.";
  else {
    const r = await call("POST", "/api/ssh", { on: true, passkey }, TIME);
    text.textContent = r.error === "wrong" ? "This is not a passkey of yours. Use the password." : await done(r, NOT_ON);
  }
  button.disabled = false;
});
