// @ts-check
// The menu of the settings and its pages. Each page has an address, such as #settings/updates.

import { get } from "./dom.js";

const NAMES = /** @type {const} */ (["video", "account", "users", "agents", "network", "time", "device", "updates"]);
/** @typedef {typeof NAMES[number]} Name */

const dialog = get("settings", HTMLDialogElement);
const pages = get("pages", HTMLElement);
/** Then the menu is a page of its own. The same width as in style.css. */
const narrow = matchMedia("(max-width: 44rem)");
/** The page that somebody chose, or nothing for the menu. @type {Name | ""} */
let chosen = "";
/** Loads what the pages show. @type {() => void} */
let load = () => {};
/** Whether the settings can be shown now. @type {() => boolean} */
let ready = () => false;

/** @param {Name} name */
const page = (name) => get(`page-${name}`, HTMLElement);
/** @param {Name} name */
const link = (name) => /** @type {HTMLAnchorElement} */ (dialog.querySelector(`a[href="#settings/${name}"]`));

/** A page is there when this user may use a part of it, and the device has it. @param {Name} name */
const exists = (name) => [...page(name).querySelectorAll(":scope > section")].some((s) => !(/** @type {HTMLElement} */ (s)).hidden && !s.classList.contains("forbidden"));

/** An observer hears of each change, so nothing is set again that is so already. @param {HTMLElement | null} e @param {boolean} hidden */
function hide(e, hidden) {
  if (e && e.hidden !== hidden) e.hidden = hidden;
}

function draw() {
  const there = NAMES.filter(exists);
  const shown = chosen && there.includes(chosen) ? chosen : narrow.matches ? "" : there[0];
  for (const name of NAMES) {
    hide(link(name).parentElement, !there.includes(name));
    hide(page(name), name !== shown);
    if (name === shown) link(name).setAttribute("aria-current", "page");
    else link(name).removeAttribute("aria-current");
  }
  dialog.dataset.view = shown ? "page" : "menu";
}
// The parts come and go when the device answers.
new MutationObserver(draw).observe(pages, { subtree: true, attributes: true, attributeFilter: ["hidden", "class"] });
narrow.addEventListener("change", draw);

/** @param {string} name */
const known = (name) => NAMES.find((n) => n === name) ?? "";

/** @param {string} name */
function choose(name) {
  const before = chosen;
  // Without a wish it is the first page, and it stays that one when others come in later.
  chosen = known(name) || (narrow.matches ? "" : NAMES.find(exists) ?? "");
  draw();
  pages.scrollTop = 0;
  if (!narrow.matches) return;
  // The link that had the focus is gone.
  if (chosen) page(chosen).querySelector("h2")?.focus();
  else if (before) link(before).focus();
}

/** @param {Name | ""} [name] */
export function openSettings(name = "") {
  if (!dialog.open) {
    // The way back in the browser closes them again.
    history.pushState(null, "", name ? `#settings/${name}` : "#settings");
    dialog.showModal();
    load();
  } else history.replaceState(null, "", name ? `#settings/${name}` : "#settings");
  choose(name);
  if (chosen && !narrow.matches) link(chosen).focus();
}

/** Follows the address of the page. */
export function route() {
  const wanted = /^#settings(?:\/([a-z]+))?$/.exec(location.hash);
  if (!wanted) return dialog.open ? dialog.close() : undefined;
  if (!ready()) return;
  if (!dialog.open) {
    dialog.showModal();
    load();
  }
  choose(wanted[1] ?? "");
}
addEventListener("hashchange", route);
dialog.addEventListener("close", () => {
  if (location.hash.startsWith("#settings")) history.replaceState(null, "", location.pathname);
});
get("settings-back", HTMLButtonElement).addEventListener("click", () => {
  history.replaceState(null, "", "#settings");
  choose("");
});

/** @param {{ load: () => void, ready: () => boolean }} given */
export function setSettings(given) {
  ({ load, ready } = given);
}
