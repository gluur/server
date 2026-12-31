// @ts-check
// The memory card of a device that has its system in storage of its own.

import { call, problem } from "./api.js";
import { get } from "./dom.js";
import { bytes } from "./drive.js";
import { isAdministrator } from "./users.js";

const section = get("memory", HTMLElement);
const text = get("memory-text", HTMLElement);
const wrong = get("memory-problem", HTMLElement);
const button = get("memory-button", HTMLButtonElement);
const form = get("memory-form", HTMLFormElement);
/** While it is erased, and otherwise. */
const SOON = 1000, AGAIN = 5000;
/** After so many looks it should have begun. */
const BEGIN = 10;

/** @typedef {{ possible: boolean, on: string, slot: string, id: string | null, size: number, contents: string, unseen: number }} Card */
/** @type {Card | undefined} */
let card;
/** Whether the page asks for the password. */
let asks = false;
/** @type {number | undefined} */
let timer;
/** @type {() => void} */
let restarts = () => {};

/** @param {() => void} then the device restarts */
export function setCardRestart(then) {
  restarts = then;
}

/** @param {Card} c */
function describe(c) {
  const size = c.size ? `${bytes(c.size)} ` : "";
  const ask = isAdministrator() ? "" : " An administrator can do that.";
  switch (c.slot) {
    case "used": {
      const n = c.unseen;
      const more = n ? ` ${n} image${n === 1 ? " is" : "s are"} in the device itself. You see ${n === 1 ? "it" : "them"} again without the card.` : "";
      return `Images are on the memory card.${more}`;
    }
    case "ready": return `This memory card has images from a Gluur device. It is used after a restart of the device.${ask}`;
    case "other": return `There is a ${size}memory card with other files${c.contents ? ` (${c.contents})` : ""}. It is not used. To keep images on it, it must be erased.${ask}`;
    case "damaged": return `The memory card is damaged, so images are in the device itself. To use the card again, it must be erased.${ask}`;
    case "failed": return "The memory card could not be erased. It is probably worn out: try another one.";
    case "erasing": return "The memory card is being erased. The device restarts after that.";
    case "gone": return `The memory card was taken out, so its images are gone. Put it back and restart the device, or restart without it to use the storage of the device.${ask}`;
    default: return "";
  }
}

function draw() {
  const now = card?.possible ? describe(card) : "";
  section.hidden = !now;
  // The device still knows their names for a while, but nobody can use them.
  for (const id of ["images", "images-free"]) get(id, HTMLElement).hidden = card?.slot === "gone";
  text.textContent = now;
  const erase = ["other", "damaged", "failed"].includes(card?.slot ?? "") && card?.id;
  const restart = ["ready", "gone"].includes(card?.slot ?? "");
  if (!erase || !isAdministrator()) asks = false;
  if (!asks) form.reset();
  form.hidden = !asks;
  button.hidden = asks || !isAdministrator() || !(erase || restart);
  button.textContent = erase ? "Erase this card\u2026" : "Restart the device";
}

/** Shows it, and then follows it until the panel is closed. */
export async function followCard() {
  clearTimeout(timer);
  const r = await call("GET", "/api/card");
  if (r.ok) {
    // Another card is another question.
    if (r.data.id !== card?.id || r.data.slot !== card?.slot) asks = false;
    card = r.data;
  }
  draw();
  // It stops when it is no longer erased: the device restarts, or it did not work.
  if (card?.possible && section.parentElement?.matches(":popover-open")) {
    timer = setTimeout(followCard, card.slot === "erasing" ? SOON : AGAIN);
  }
}

/** @param {boolean} now */
function ask(now) {
  asks = now;
  wrong.textContent = "";
  const said = form.querySelector(".problem");
  if (said) said.textContent = "";
  draw();
  (asks ? get("memory-password", HTMLInputElement) : button).focus();
}

button.addEventListener("click", async () => {
  if (!card) return;
  if (!["ready", "gone"].includes(card.slot)) return ask(true);
  wrong.textContent = "";
  button.disabled = true;
  const r = await call("POST", "/api/card", {}, 90000);
  button.disabled = false;
  if (r.ok) return restarts();
  wrong.textContent = problem(r, "");
  return followCard();
});
get("memory-cancel", HTMLButtonElement).addEventListener("click", () => ask(false));

/** Returns what is wrong, or nothing. @param {string} password */
export async function eraseCard(password) {
  if (!card) return "";
  const r = await call("POST", "/api/card", { erase: card.id, password }, 90000);
  if (!r.ok) return problem(r, "The password is not right.");
  // It can fail within the first seconds, so the page waits for the end of it.
  card = { ...card, slot: "erasing" };
  draw();
  followErasing();
  return "";
}

async function followErasing() {
  let began = false;
  for (let n = 0; ; n += 1) {
    await new Promise((go) => setTimeout(go, SOON));
    const now = await call("GET", "/api/card");
    if (!now.ok || now.data.slot === "ready") return restarts();
    // The system needs a moment before it says that it erases.
    began ||= now.data.slot === "erasing";
    if (now.data.slot === "erasing" || (!began && n < BEGIN)) continue;
    card = now.data;
    if (card?.slot !== "failed") wrong.textContent = "The card was not erased. The log of the device says why.";
    return draw();
  }
}
