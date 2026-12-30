// Moves the mouse of the computer a little while nobody uses it, so that its screen stays on.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("mouse", HTMLElement);
const wiggle = get("mouse-wiggle", HTMLInputElement);
const wrong = get("mouse-problem", HTMLElement);

/** @param {boolean} decides */
export async function showMouse(decides) {
  section.hidden = true;
  if (!decides) return;
  const r = await call("GET", "/api/mouse");
  if (!r.ok) return;
  wiggle.checked = r.data.wiggle;
  wrong.textContent = "";
  section.hidden = false;
}

wiggle.addEventListener("change", async () => {
  const r = await call("POST", "/api/mouse", { wiggle: wiggle.checked });
  if (r.ok) return void (wrong.textContent = "");
  await showMouse(true);
  wrong.textContent = problem(r, "That could not be saved.");
});
