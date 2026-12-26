// The tiny screen on the device: when it turns off.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("panel", HTMLElement);
const choice = get("panel-minutes", HTMLSelectElement);
const state = get("panel-state", HTMLElement);
const wrong = get("panel-problem", HTMLElement);

function hint() {
  get("panel-burn", HTMLElement).hidden = choice.value !== "0";
}

/** @param {{ possible: boolean, button: boolean, minutes: number, works: boolean | null }} now */
function show(now) {
  choice.value = String(now.minutes);
  get("panel-button", HTMLElement).hidden = !now.button;
  get("panel-alone", HTMLElement).hidden = now.button;
  state.textContent = now.works === false ? "The screen does not answer. It may be broken or not connected." : "";
  hint();
}

/** @param {boolean} decides */
export async function showPanel(decides) {
  section.hidden = true;
  if (!decides) return;
  const r = await call("GET", "/api/screen");
  if (!r.ok || !r.data.possible) return;
  show(r.data);
  wrong.textContent = "";
  section.hidden = false;
}

choice.addEventListener("change", async () => {
  hint();
  const r = await call("POST", "/api/screen", { minutes: Number(choice.value) });
  if (r.ok) return void (wrong.textContent = "");
  await showPanel(true);
  wrong.textContent = problem(r, "The time could not be saved.");
});
