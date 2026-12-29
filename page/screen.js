// The screen on the device: when it turns off, and whether it has buttons for the computer.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("panel", HTMLElement);
const choice = get("panel-minutes", HTMLSelectElement);
const power = get("panel-power", HTMLInputElement);
/** People can touch it. */
let touch = false;
const rotation = get("panel-rotation", HTMLSelectElement);
const live = get("panel-live", HTMLInputElement);
const main = get("panel-main", HTMLSelectElement);
/** @type {Record<string, string>} */
const NAMES = { face: "Face", vitals: "Device health", traffic: "Network traffic", picture: "Picture", storage: "Storage", computer: "Computer", events: "What happened", address: "Address", status: "Status" };
const state = get("panel-state", HTMLElement);
const wrong = get("panel-problem", HTMLElement);

function hint() {
  get("panel-burn", HTMLElement).hidden = touch || choice.value !== "0";
}

/** @param {{ possible: boolean, button: boolean, touch: boolean, minutes: number, works: boolean | null, can_press: boolean, power_buttons: boolean, rotation: number, main: string, mains: string[], live: boolean }} now */
function show(now) {
  choice.value = String(now.minutes);
  get("panel-button", HTMLElement).hidden = !now.button;
  touch = now.touch;
  get("panel-touch", HTMLElement).hidden = !touch;
  get("panel-alone", HTMLElement).hidden = touch;
  get("panel-power-part", HTMLElement).hidden = !now.can_press;
  get("panel-live-part", HTMLElement).hidden = !touch;
  live.checked = now.live;
  main.replaceChildren(...now.mains.map((m) => new Option(NAMES[m] ?? m, m)));
  main.value = now.main;
  rotation.value = String(now.rotation);
  power.checked = now.power_buttons;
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

live.addEventListener("change", async () => {
  const r = await call("POST", "/api/screen", { live: live.checked });
  if (r.ok) return void (wrong.textContent = "");
  await showPanel(true);
  wrong.textContent = problem(r, "That could not be saved.");
});

main.addEventListener("change", async () => {
  const r = await call("POST", "/api/screen", { main: main.value });
  if (r.ok) return void (wrong.textContent = "");
  await showPanel(true);
  wrong.textContent = problem(r, "The main screen could not be saved.");
});

rotation.addEventListener("change", async () => {
  const r = await call("POST", "/api/screen", { rotation: Number(rotation.value) });
  if (r.ok) return void (wrong.textContent = "");
  await showPanel(true);
  wrong.textContent = problem(r, "The rotation could not be saved.");
});

get("panel-on", HTMLButtonElement).addEventListener("click", async () => {
  const r = await call("POST", "/api/screen", { on: true });
  wrong.textContent = r.ok ? "" : problem(r, "The screen could not be turned on.");
});

power.addEventListener("change", async () => {
  const r = await call("POST", "/api/screen", { power_buttons: power.checked });
  if (r.ok) return void (wrong.textContent = "");
  await showPanel(true);
  wrong.textContent = problem(r, "That could not be saved.");
});
