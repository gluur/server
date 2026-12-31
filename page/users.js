// @ts-check
// The users, and what each of them may do. The device checks everything again; here we only hide what is not possible.

import { call, problem } from "./api.js";
import { get } from "./dom.js";

/** @typedef {{ id: string, name: string, rights: string[], offered: string[] }} Me What this device has at all is in `offered`. */
/** @typedef {{ id: string, name: string, rights: string[], enabled: boolean, passkeys: number, codes: boolean, me: boolean, mine: boolean }} User */

/** @type {[string, string][]} */
const RIGHTS = [
  ["watch", "Watch the screen"],
  ["input", "Keyboard and mouse"],
  ["power", "Power and reset"],
  ["drive", "Insert and eject images"],
  ["images", "Upload and delete images"],
  ["settings", "Change video, USB, network, clock and other device settings"],
  ["updates", "Install updates"],
  ["users", "Manage users"],
];
/** Those that this device has. */
let ALL = RIGHTS.map(([r]) => r);
/** Useless without the screen. */
const SEEING = ["input", "power", "drive"];
/** @type {() => [string, string, string[]][]} */
const sets = () => [
  ["viewer", "Viewer", ["watch"]],
  ["operator", "Operator", ["watch", "input", "power", "drive"].filter((r) => ALL.includes(r))],
  ["admin", "Administrator", ALL],
];

const part = get("user-part", HTMLElement);
const title = get("user-title", HTMLElement);
const list = get("users-list", HTMLElement);
/** Something about the users may have changed. */
export const changed = new EventTarget();
const wrong = get("users-problem", HTMLElement);
const form = get("user", HTMLFormElement);
const custom = get("user-custom", HTMLElement);
const enabledPart = get("user-enabled-part", HTMLElement);
const enabled = get("user-enabled", HTMLInputElement);
const codesPart = get("user-codes-part", HTMLElement);
const codes = get("user-codes", HTMLInputElement);
const nameField = get("user-name", HTMLInputElement);
const secret = get("user-secret", HTMLInputElement);
const own = get("user-password", HTMLInputElement);
const remove = get("user-delete", HTMLButtonElement);
const formProblem = /** @type {HTMLElement} */ (form.querySelector(".problem"));

/** @type {Me} */
let me = { id: "", name: "", rights: [], offered: ALL };
/** @type {User | undefined} The one that is changed now. Without one it is a new user. */
let user;
let sure = false;

/** Whoever uses the page now. @param {Me} who */
export function setMe(who) {
  me = who;
  ALL = RIGHTS.map(([r]) => r).filter((r) => who.offered.includes(r));
  for (const [r] of RIGHTS) get(`right-${r}`, HTMLElement).closest("label")?.classList.toggle("forbidden", !ALL.includes(r));
}

/** @param {string[]} a @param {string[]} b */
const same = (a, b) => a.length === b.length && a.every((r) => b.includes(r));

/** @param {string[]} rights */
const setOf = (rights) => sets().find(([, , all]) => same(all, rights))?.[0] ?? "custom";

/** @param {string} right */
const box = (right) => get(`right-${right}`, HTMLInputElement);

for (const [right, text] of RIGHTS) {
  const label = document.createElement("label");
  const input = document.createElement("input");
  input.type = "checkbox";
  input.id = `right-${right}`;
  label.append(input, text);
  custom.append(label);
  input.addEventListener("change", () => {
    // Who uses the computer also sees it.
    if (input.checked && SEEING.includes(right)) box("watch").checked = true;
    if (!input.checked && right === "watch") for (const r of SEEING) box(r).checked = false;
  });
}

/** Whoever may do everything. */
export const isAdministrator = () => same(me.rights, ALL);

/** Whether we may give this one to somebody who does not have it. @param {string} right */
const gives = (right) => me.rights.includes(right) && (right !== "users" || same(me.rights, ALL));

/** @param {string[]} rights */
function tick(rights) {
  for (const r of ALL) box(r).checked = rights.includes(r);
}

for (const set of [...sets().map(([name]) => name), "custom"]) {
  get(`set-${set}`, HTMLInputElement).addEventListener("change", () => {
    custom.hidden = set !== "custom";
    if (set !== "custom") tick(sets().find(([name]) => name === set)?.[2] ?? []);
  });
}

/** @param {User | undefined} who */
function open(who) {
  user = who;
  sure = false;
  form.reset();
  const has = who?.rights ?? ["watch"];
  title.textContent = who ? `Change ${who.name}` : "New user";
  nameField.value = who?.name ?? "";
  tick(has);
  for (const r of ALL) box(r).disabled = !gives(r) && !has.includes(r);
  for (const [set, , rights] of sets()) {
    get(`set-${set}`, HTMLInputElement).disabled = !rights.every((r) => gives(r) || has.includes(r));
  }
  const set = setOf(has);
  get(`set-${set}`, HTMLInputElement).checked = true;
  custom.hidden = set !== "custom";
  enabledPart.hidden = !who;
  enabled.checked = who?.enabled ?? true;
  codesPart.hidden = !who?.codes;
  codes.checked = who?.codes ?? false;
  secret.required = !who;
  get("user-secret-label", HTMLElement).textContent = who ? "New password for this user (optional)" : "Password for this user";
  get("user-secret-hint", HTMLElement).textContent = who
    ? "Leave it empty to keep the password. A new one logs the user out and removes the user's passkeys and tokens."
    : "At least 10 characters. The user can change it after logging in.";
  remove.hidden = !who;
  remove.textContent = "Delete this user";
  formProblem.textContent = "";
  part.hidden = false;
  get("user-add", HTMLElement).setAttribute("aria-expanded", String(!who));
  part.scrollIntoView({ block: "nearest" });
  nameField.focus();
}

export function closeUser() {
  part.hidden = true;
  get("user-add", HTMLElement).setAttribute("aria-expanded", "false");
  form.reset();
}
get("user-add", HTMLButtonElement).addEventListener("click", () => (part.hidden || user ? open(undefined) : closeUser()));
get("user-cancel", HTMLButtonElement).addEventListener("click", closeUser);

/** @param {import("./api.js").Reply} r */
const told = (r) => (r.error === "gone" ? "This user is no longer there." : problem(r, "Your Gluur password is not right."));

/** Adds or changes the user. Returns the text of a problem, or nothing. */
export async function sendUser() {
  const rights = ALL.filter((r) => box(r).checked);
  const [name, password] = [nameField.value.trim(), own.value];
  let r;
  if (user) {
    /** @type {{ name?: string, rights?: string[], enabled?: boolean, secret?: string, no_codes?: boolean }} */
    const change = {};
    if (name !== user.name) change.name = name;
    if (!same(rights, user.rights)) change.rights = rights;
    if (enabled.checked !== user.enabled) change.enabled = enabled.checked;
    if (secret.value) change.secret = secret.value;
    if (user.codes && !codes.checked) change.no_codes = true;
    r = await call("POST", `/api/users/${user.id}`, { change, password });
  } else {
    r = await call("POST", "/api/users", { name, rights, secret: secret.value, password });
  }
  if (!r.ok) return told(r);
  closeUser();
  await listUsers();
  return "";
}

remove.addEventListener("click", async () => {
  formProblem.textContent = "";
  if (!own.value) {
    formProblem.textContent = "Type your Gluur password first.";
    own.focus();
    return;
  }
  if (!sure) {
    sure = true;
    remove.textContent = "Really delete this user";
    return;
  }
  remove.disabled = true;
  const r = await call("DELETE", `/api/users/${user?.id}`, { password: own.value });
  remove.disabled = false;
  if (!r.ok) {
    formProblem.textContent = told(r);
    return;
  }
  closeUser();
  listUsers();
});

export async function listUsers() {
  changed.dispatchEvent(new Event("change"));
  const r = await call("GET", "/api/users");
  wrong.textContent = r.ok ? "" : problem(r, "");
  if (!r.ok) return;
  const items = r.data.map((/** @type {User} */ u) => {
    const row = /** @type {DocumentFragment} */ (get("user-row", HTMLTemplateElement).content.cloneNode(true));
    /** @param {string} what */
    const piece = (what) => /** @type {HTMLElement} */ (row.querySelector(what));
    const set = sets().find(([name]) => name === setOf(u.rights))?.[1];
    const texts = RIGHTS.filter(([name]) => u.rights.includes(name)).map(([, text]) => text);
    piece("bdi").textContent = u.name;
    piece(".you").hidden = !u.me;
    piece(".off").hidden = u.enabled;
    piece("small").textContent = set ?? (texts.join(", ") || "No permissions");
    piece("button").hidden = !u.mine;
    piece("button").setAttribute("aria-label", `Change ${u.name}`);
    piece("button").addEventListener("click", () => open(u));
    return row;
  });
  list.replaceChildren(...items);
}
