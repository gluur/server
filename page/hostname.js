// @ts-check
// The name of the device, and what ends when it gets another one.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

/** @typedef {{ user: string, name: string | null, site: string }} Passkey */
/** @typedef {{ possible: boolean, name: string, default: string, used: string, settled: boolean, ownCertificate: boolean, passkeys: Passkey[] }} Naming */

const section = get("hostname", HTMLElement);
const field = get("hostname-name", HTMLInputElement);
const form = get("hostname-form", HTMLFormElement);
const change = get("hostname-change", HTMLElement);
const wrong = /** @type {HTMLElement} */ (form.querySelector(".problem"));
const done = get("hostname-done", HTMLElement);
const BAD = "Use letters, digits and -, but no - at the start or the end. 63 at most.";
/** The system may need its time, and then it asks the network whether the name is free. */
const TIME = 110000;
/** @type {Naming | undefined} */
let now;

/** @param {string} name */
const address = (name) => `https://${name.toLowerCase()}${location.port ? `:${location.port}` : ""}`;
/** The name that the device has or should have. @param {Naming} n */
const wanted = (n) => n.name || n.default;
/** Names that this page may have in the address bar and that end with the old name. @param {Naming} n */
const old = (n) => [n.used, `${wanted(n)}.local`, wanted(n)].map((o) => o.toLowerCase());

/** @param {string} id @param {string[]} lines */
function list(id, lines) {
  get(id, HTMLElement).replaceChildren(...lines.map((text) => {
    const e = document.createElement("li");
    e.textContent = text;
    return e;
  }));
}

/** @param {Passkey[]} all */
function passkeys(all) {
  const mine = all.filter((p) => p.name !== null).map((p) => `Yours: \u201c${p.name}\u201d for ${p.site}`);
  /** @type {Map<string, number>} */
  const others = new Map();
  for (const p of all) if (p.name === null) others.set(p.user, (others.get(p.user) ?? 0) + 1);
  return [...mine, ...[...others].map(([user, n]) => `${user}: ${n} ${n === 1 ? "passkey" : "passkeys"}`)];
}

/** What a new name does, before somebody saves it. */
function preview() {
  if (!now) return;
  const name = field.value.trim();
  const good = !name || /^(?!-)[A-Za-z0-9-]{1,63}(?<!-)$/.test(name);
  wrong.textContent = good ? "" : BAD;
  const next = name || now.default;
  const other = next.toLowerCase() !== wanted(now).toLowerCase();
  change.hidden = !good || !other;
  // A field that nobody sees must not keep the form from saying something.
  get("hostname-password", HTMLInputElement).disabled = change.hidden;
  if (change.hidden) return;
  done.hidden = true;
  get("hostname-new", HTMLElement).textContent = address(`${next}.local`);
  const before = now.used || `${wanted(now)}.local`;
  get("hostname-old", HTMLElement).textContent = address(before);
  get("hostname-certificate", HTMLElement).textContent = now.ownCertificate
    ? "Your own certificate stays. If it is not for the new address, browsers warn there."
    : "The device makes a new certificate. So browsers warn once more, at every address of this device.";
  // They work again under this name.
  const ending = now.passkeys.filter((p) => p.site.split(".")[0] !== next.toLowerCase());
  get("hostname-passkeys", HTMLElement).hidden = !ending.length;
  list("hostname-passkeys-list", passkeys(ending));
}
field.addEventListener("input", async () => {
  const first = change.hidden;
  preview();
  if (!first || change.hidden) return;
  // Somebody may have made or deleted a passkey since the settings were opened.
  const r = await call("GET", "/api/hostname");
  if (!r.ok || !r.data.possible || change.hidden) return;
  now = r.data;
  preview();
});

/** @param {Naming} n */
function show(n) {
  now = n;
  section.hidden = !n.possible;
  if (!n.possible) return;
  get("hostname-now", HTMLElement).textContent = wanted(n);
  get("hostname-address", HTMLElement).textContent = n.used ? address(n.used) : "";
  get("hostname-address-part", HTMLElement).hidden = !n.used;
  get("hostname-none", HTMLElement).hidden = Boolean(n.used);
  get("hostname-default", HTMLElement).textContent = n.default;
  field.value = n.name;
  field.placeholder = n.default;
  preview();
}

/** @param {boolean} decides whether this user is an administrator */
export async function showHostname(decides) {
  if (!decides) return void (section.hidden = true);
  const r = await call("GET", "/api/hostname");
  if (!r.ok) return;
  form.reset();
  done.hidden = true;
  show(r.data);
}

/**
 * What the person has to do now. This page may be at an address that no longer works. Only the system knows the new one: under the name that
 * somebody chose there can be another device, and nobody should type a password there.
 * @param {Naming} before
 * @param {Naming} n
 */
function arrived(before, n) {
  const link = get("hostname-link", HTMLAnchorElement);
  const here = location.hostname;
  // Somebody may have changed the name before and still be at an even older address.
  const ends = here !== n.used.toLowerCase() && (here.endsWith(".local") || old(before).includes(here));
  get("hostname-link-part", HTMLElement).hidden = !n.used;
  if (n.used) link.href = link.textContent = address(n.used);
  else link.removeAttribute("href");
  const name = wanted(n);
  get("hostname-taken", HTMLElement).textContent = !n.used
    ? "Its address is not known yet, because the device first asks the network whether the name is free. Open the settings again in a minute to see it."
    : !n.settled ? `The network does not know it as ${name} yet, but under this name.`
    : n.used.toLowerCase() !== `${name}.local`.toLowerCase() ? `Another device in the network already has the name ${name}, so this one got another number.`
    : "";
  get("hostname-stay", HTMLElement).textContent = ends
    ? n.settled ? "The address of this page no longer works. Log in at the new one with your password."
      : "The address of this page may stop working. The one with numbers, which your router shows, still works."
    : before.ownCertificate ? "You can also stay at the address of this page."
    : "You can also stay at the address of this page. Load it again, because the certificate is new.";
  done.hidden = false;
  done.scrollIntoView({ block: "nearest" });
  if (n.used) link.focus({ preventScroll: true });
}

/** @param {string} password */
export async function saveHostname(password) {
  if (!now) return "";
  if (change.hidden) return wrong.textContent || "This is already the name of the device.";
  const before = now;
  const r = await call("POST", "/api/hostname", { name: field.value.trim(), password }, TIME);
  if (r.error === "hostname") return BAD;
  if (r.error === "system") return "The device did not confirm the new name. Gluur tries it again by itself. The log of the device says why.";
  if (!r.ok) return problem(r, "The password is not right.");
  get("hostname-password", HTMLInputElement).value = "";
  show(r.data);
  arrived(before, r.data);
  // Not an empty text: the form would lose the name.
  return null;
}
get("hostname-cancel", HTMLButtonElement).addEventListener("click", () => {
  get("hostname-password", HTMLInputElement).value = "";
  field.value = now?.name ?? "";
  preview();
  field.focus();
});
