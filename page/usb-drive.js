// @ts-check
// The card as a USB drive for the computer at the USB port.
import { call, problem } from "./api.js";
import { get } from "./dom.js";

const section = get("usb-drive", HTMLElement);
const minutes = get("usb-drive-minutes", HTMLSelectElement);
const failed = get("usb-drive-problem", HTMLElement);
/** @type {(until: string) => void} */
let opened = () => {};

/** @param {(until: string) => void} then the device restarts */
export function setDriveRestart(then) {
  opened = then;
}

/** @param {number} n */
function show(n) {
  minutes.value = String(n);
}

/** @param {boolean} decides whether this user is an administrator */
export async function showUsbDrive(decides) {
  section.hidden = true;
  if (!decides) return;
  const r = await call("GET", "/api/usb-drive");
  if (!r.ok || !r.data.possible) return;
  get("usb-drive-form", HTMLFormElement).reset();
  failed.textContent = "";
  show(r.data.minutes);
  section.hidden = false;
}

minutes.addEventListener("change", async () => {
  minutes.disabled = true;
  failed.textContent = "";
  const r = await call("POST", "/api/usb-drive", { minutes: Number(minutes.value) }, 90000);
  minutes.disabled = false;
  if (r.ok) return;
  failed.textContent = r.error === "system"
    ? "The system of the device did not take this. The log of the device says why."
    : problem(r, "");
  const now = await call("GET", "/api/usb-drive");
  if (now.ok && now.data.possible) show(now.data.minutes);
});

/** @param {string} password */
export async function openUsbDrive(password) {
  const r = await call("POST", "/api/usb-drive/open", { password }, 90000);
  if (r.error === "system") return "The system of the device did not take this. The log of the device says why.";
  if (!r.ok) return problem(r, "The password is not right.");
  opened(minutes.value === "0" ? "until you eject the drive" : "until the drive is ejected or closes");
  return "";
}
