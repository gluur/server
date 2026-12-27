// @ts-check
// Codes from an authenticator app, as a second step after the password.

import { call, duration, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("codes", HTMLElement);
const on = get("codes-on", HTMLElement);
const opener = get("codes-open", HTMLButtonElement);
const step = get("codes-check", HTMLFormElement);
const picture = get("codes-picture", HTMLElement);
const fresh = get("codes-fresh", HTMLElement);
const list = get("codes-recovery", HTMLElement);

/** @param {string[]} rows one letter for each square, 1 is dark */
function draw(rows) {
  const ns = "http://www.w3.org/2000/svg";
  // Readers need four empty squares around it.
  const size = rows.length + 8;
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", `0 0 ${size} ${size}`);
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "The code for your app as a picture. The key below is the same as text.");
  const paper = document.createElementNS(ns, "rect");
  paper.setAttribute("width", String(size));
  paper.setAttribute("height", String(size));
  paper.setAttribute("fill", "#fff");
  const ink = document.createElementNS(ns, "path");
  const squares = rows.flatMap((row, y) => [...row].map((c, x) => (c === "1" ? `M${x + 4} ${y + 4}h1v1h-1z` : "")));
  ink.setAttribute("d", squares.join(""));
  ink.setAttribute("fill", "#000");
  ink.setAttribute("shape-rendering", "crispEdges");
  svg.append(paper, ink);
  picture.replaceChildren(svg);
}

const FORMS = ["codes-new", "codes-renew", "codes-end"];

/** Shows this form, and closes the others. Recovery codes that somebody still reads stay. @param {string} name one of `FORMS`, or nothing */
function openForm(name) {
  for (const f of FORMS) {
    const form = get(f, HTMLFormElement);
    form.hidden = f !== name;
    form.reset();
    /** @type {HTMLElement} */ (form.querySelector(".problem")).textContent = "";
  }
  for (const b of section.querySelectorAll("[aria-controls]")) b.setAttribute("aria-expanded", String(b.getAttribute("aria-controls") === name));
  if (!name) return;
  get(name, HTMLFormElement).scrollIntoView({ block: "nearest" });
  get(`${name}-password`, HTMLInputElement).focus({ preventScroll: true });
}

/** Forgets what nobody should see later. */
export function closeCodes() {
  for (const e of [picture, get("codes-key", HTMLElement), list]) e.replaceChildren();
  get("codes-link", HTMLAnchorElement).removeAttribute("href");
  step.reset();
  /** @type {HTMLElement} */ (step.querySelector(".problem")).textContent = "";
  step.hidden = true;
  openForm("");
  fresh.hidden = true;
}

/** @param {string[]} codes */
function showRecovery(codes) {
  closeCodes();
  list.replaceChildren(...codes.map((c) => {
    const li = document.createElement("li");
    li.textContent = c;
    return li;
  }));
  fresh.hidden = false;
  fresh.scrollIntoView({ block: "nearest" });
}

/** Shows whether codes are on. Returns "login" when nobody is logged in any more. */
export async function showCodes() {
  const r = await call("GET", "/api/codes");
  const state = get("codes-state", HTMLElement);
  if (!r.ok) {
    state.textContent = problem(r, "");
    state.hidden = false;
    return r.error;
  }
  const left = r.data.recovery;
  on.hidden = !r.data.on;
  opener.hidden = r.data.on || !step.hidden;
  state.hidden = r.data.on;
  get("codes-left", HTMLElement).textContent = `You have ${left} recovery code${left === 1 ? "" : "s"} left.${left < 4 ? " Make new ones soon." : " Each works once, when you do not have your phone."}`;
  state.textContent = r.data.on ? "" : "Two-factor authentication is off. Your password alone is enough to log in.";
  const wrong = Math.abs(r.data.time - Date.now() / 1000);
  const clock = get("codes-clock", HTMLElement);
  clock.hidden = wrong < 45;
  clock.textContent = `The clocks of the device and of this computer differ by ${duration(Math.round(wrong))}. Codes work only when the device has the right time. It gets it from the internet. Recovery codes and passkeys always work.`;
  return "";
}

/** First the password. @param {string} password */
export async function beginCodes(password) {
  const r = await call("POST", "/api/codes/new", { password });
  if (!r.ok) return problem(r, "The password is not right.");
  closeCodes();
  if (r.data.picture) draw(r.data.picture);
  get("codes-key", HTMLElement).textContent = r.data.secret.match(/.{1,4}/g).join(" ");
  get("codes-link", HTMLAnchorElement).href = r.data.link;
  opener.hidden = true;
  get("codes-state", HTMLElement).hidden = true;
  step.hidden = false;
  get("codes-code", HTMLInputElement).focus();
  return "";
}

/** Then a code, which shows that the app has the key. @param {string} code */
export async function turnOnCodes(code) {
  const r = await call("POST", "/api/codes", { code });
  if (!r.ok) return problem(r, "");
  showRecovery(r.data.recovery);
  await showCodes();
  return "";
}

/** @param {string} password */
export async function newRecovery(password) {
  const r = await call("POST", "/api/codes/recovery", { password });
  if (!r.ok) return problem(r, "The password is not right.");
  showRecovery(r.data.recovery);
  await showCodes();
  return "";
}

/** @param {string} password */
export async function turnOffCodes(password) {
  const r = await call("DELETE", "/api/codes", { password });
  if (!r.ok) return problem(r, "The password is not right.");
  closeCodes();
  await showCodes();
  return "";
}

for (const b of section.querySelectorAll("[aria-controls]")) {
  const name = b.getAttribute("aria-controls") ?? "";
  b.addEventListener("click", () => openForm(get(name, HTMLElement).hidden ? name : ""));
}
for (const b of section.querySelectorAll(".codes-close")) b.addEventListener("click", () => openForm(""));
get("codes-cancel", HTMLButtonElement).addEventListener("click", () => {
  closeCodes();
  showCodes();
});
get("codes-done", HTMLButtonElement).addEventListener("click", closeCodes);
