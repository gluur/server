// @ts-check
// The screens of the page.

import { call, duration, problem } from "./api.js";
import { sendAcme, showAcme } from "./acme.js";
import { Board } from "./board.js";
import { showMouse } from "./mouse.js";
import { showPanel } from "./screen.js";
import { showTime } from "./time.js";
import { addToken, closeToken, letIn, showTokens } from "./tokens.js";
import { beginCodes, closeCodes, newRecovery, showCodes, turnOffCodes, turnOnCodes } from "./codes.js";
import { get } from "./dom.js";
import { eraseCard, followCard, setCardRestart } from "./card.js";
import { DrivePanel } from "./drive.js";
import { InputSender } from "./input.js";
import { COMBINATIONS, HOLDS, KEYS } from "./keys.js";
import { Live } from "./live.js";
import { closeNetwork, fillNetwork, sendWifi, sendWifiOff, sendWired, showNetwork } from "./network.js";
import { closePaste, followPaste, setPaste } from "./paste.js";
import { Peek } from "./peek.js";
import { addPasskey, obstacle, passkeyForm, passkeyLogin, showPasskeys } from "./passkeys.js";
import { openSettings, route, setSettings } from "./settings.js";
import { explain, goBack, hasArrived, hasFailed, install, installNew, later, lookNow, openUpdate, refreshNews, remember, restarted, setLook, setReader, setRestart, showVersion } from "./update.js";
import { saveHostname, showHostname } from "./hostname.js";
import { eraseSettings, showReset } from "./reset.js";
import { openUsbDrive, setDriveRestart, showUsbDrive } from "./usb-drive.js";
import { showUsbSpeed } from "./usb-speed.js";
import { showSsh, sshAddKeys, sshOff, sshOn, sshRemoveKey, sshTake } from "./ssh.js";
import { changed, closeUser, isAdministrator, listUsers, sendUser, setMe } from "./users.js";

const door = get("door", HTMLElement);
const setup = get("setup", HTMLFormElement);
const login = get("login", HTMLFormElement);
const offline = get("offline", HTMLElement);
const card = get("card", HTMLElement);
const restart = get("restart", HTMLElement);
const livePage = get("live", HTMLElement);
const stage = get("stage", HTMLElement);
const statusLine = get("status", HTMLElement);
const notice = get("notice", HTMLElement);
const noticeText = get("notice-text", HTMLElement);
const noticeButton = get("notice-button", HTMLButtonElement);
const peek = new Peek(get("peek", HTMLElement));
const typing = get("typing", HTMLTextAreaElement);
const keysPanel = get("keys", HTMLElement);
const pastePanel = get("paste", HTMLElement);
const settings = get("settings", HTMLDialogElement);
const powerPanel = get("power", HTMLElement);
const drivePanel = get("drive", HTMLElement);

/** @param {string} id */
const value = (id) => get(id, HTMLInputElement).value;

// ---- Screens ----

/** @param {HTMLElement} screen */
function show(screen) {
  for (const e of [setup, card, login, offline, restart]) e.hidden = e !== screen;
  door.hidden = screen === livePage;
  livePage.hidden = screen !== livePage;
  if (screen !== livePage) {
    live.stop();
    if (settings.open) settings.close();
    keysPanel.hidePopover();
    powerPanel.hidePopover();
    drivePanel.hidePopover();
    closePaste();
    /** @type {HTMLElement | null} */ (screen.querySelector("input:not([hidden]), button:not([hidden])"))?.focus();
  }
}

async function start() {
  const r = await call("GET", "/api/state");
  if (!r.ok) return show(offline);
  if (r.data.card) {
    for (const why of ["mistake", "name", "unreadable", "lost"]) get(`card-${why}`, HTMLElement).hidden = r.data.card !== why;
    get("card-title", HTMLElement).textContent = r.data.card === "lost" ? "The settings of this device cannot be read" : "The settings on the card do not work";
    return show(card);
  }
  if (r.data.setup) {
    const look = get("setup-look", HTMLFieldSetElement);
    look.hidden = look.disabled = !r.data.look;
    return show(setup);
  }
  get("passkey-login", HTMLElement).hidden = !r.data.passkeys || Boolean(obstacle());
  get("login-after", HTMLElement).hidden = !remember();
  if (!r.data.signedIn) return show(login);
  enter(r.data.user);
  openLive();
  route();
  if (may("updates")) aboutUpdates();
}

/** @type {import("./users.js").Me} Whoever is logged in. */
let me = { id: "", name: "", rights: [], offered: [] };

/** @param {string} right */
const may = (right) => me.rights.includes(right);

/** Shows only what this user may do. The device checks it too. @param {import("./users.js").Me} who */
function enter(who) {
  me = who;
  setMe(me);
  setReader(me.id);
  for (const e of /** @type {NodeListOf<HTMLElement>} */ (document.querySelectorAll("[data-needs]"))) {
    e.classList.toggle("forbidden", !(e.dataset.needs ?? "").split(" ").some(may));
  }
  for (const e of /** @type {NodeListOf<HTMLElement>} */ (document.querySelectorAll("[data-offered]"))) {
    e.classList.toggle("forbidden", !me.offered.includes(e.dataset.offered ?? ""));
  }
  // For programs that keep passwords. The attribute stays when a form is reset.
  for (const e of document.querySelectorAll("input[name=username][hidden]")) e.setAttribute("value", me.name);
  get("me", HTMLElement).textContent = `You are ${me.name}.`;
  if (!may("users")) closeUser();
}

/**
 * Handles a form: blocks it while it is sent, and shows what went wrong.
 * @param {HTMLFormElement} form
 * @param {() => string | null | Promise<string | null>} send returns the text of a problem, an empty one when it is done, or `null` when the person has to go on
 */
function onSubmit(form, send) {
  const text = /** @type {HTMLElement} */ (form.querySelector(".problem"));
  const button = /** @type {HTMLButtonElement} */ (form.querySelector("button.main") ?? form.querySelector("button"));
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    button.disabled = true;
    text.textContent = "";
    const said = await send();
    text.textContent = said;
    button.disabled = false;
    if (said === "") form.reset();
  });
}

onSubmit(setup, async () => {
  if (value("setup-password") !== value("setup-again")) return "The passwords are not the same.";
  const r = await call("POST", "/api/setup", {
    name: value("setup-name"),
    password: value("setup-password"),
    look: get("setup-look-yes", HTMLInputElement).checked,
  });
  if (r.error === "state") return "Somebody else has just set up this device. If you do not know who, make your own administrator with gluur.toml on its card.";
  if (!r.ok) return problem(r, "");
  await start();
  return "";
});

onSubmit(login, async () => {
  const part = get("login-code-part", HTMLElement);
  const code = get("login-code", HTMLInputElement);
  /** @type {{ name: string, password: string, code?: string }} */
  const body = { name: value("login-name"), password: value("login-password") };
  if (!part.hidden) body.code = code.value;
  const r = await call("POST", "/api/login", body);
  // Only who knows the password hears that a code is needed.
  const first = part.hidden && r.error === "code";
  part.hidden = !["code", "wrong-code", "clock", "wait", "guessed"].includes(r.error) || (part.hidden && !first);
  code.value = "";
  if (!part.hidden) code.focus();
  if (first) return null;
  if (!r.ok) return problem(r, "The name or the password is not right.");
  await start();
  return "";
});

get("passkey-login", HTMLButtonElement).addEventListener("click", async () => {
  const text = /** @type {HTMLElement} */ (login.querySelector(".problem"));
  text.textContent = "";
  text.textContent = await passkeyLogin();
  if (!text.textContent) start();
});

get("retry", HTMLButtonElement).addEventListener("click", start);
get("card-retry", HTMLButtonElement).addEventListener("click", start);

// ---- The screen of the computer ----

const live = new Live(get("video", HTMLVideoElement), get("canvas", HTMLCanvasElement), showState, showControl);
const input = new InputSender(stage, (data) => { if (may("input")) live.send(data); }, () => live.size(), () => get("keys-open", HTMLElement).focus());

setPaste(live, () => input.release());
const board = new Board(livePage, stage, input);
get("board-open", HTMLButtonElement).addEventListener("click", () => {
  board.want(!board.wanted);
  keysPanel.hidePopover();
});
// Each takes the place of the other one.
get("paste-open", HTMLButtonElement).addEventListener("click", () => pastePanel.showPopover());
get("paste-back", HTMLButtonElement).addEventListener("click", () => {
  keysPanel.showPopover();
  get("paste-open", HTMLElement).focus();
});

function openLive() {
  show(livePage);
  if (may("watch")) {
    live.start();
  } else {
    live.stop();
    clearTimeout(settling);
    peek.hide();
    notice.hidden = false;
    noticeText.textContent = "You may not see the screen of the computer.";
    noticeButton.hidden = true;
    statusLine.textContent = "";
  }
  backToScreen();
  confirmNetwork();
}

/** Keys go to the computer again. On a phone nothing is needed, and it could hide the keyboard. */
function backToScreen() {
  if (!livePage.hidden && !matchMedia("(pointer: coarse)").matches) stage.focus();
}
settings.addEventListener("close", backToScreen);
settings.addEventListener("close", closeCodes);
settings.addEventListener("close", closeToken);
const panels = [keysPanel, pastePanel, powerPanel, drivePanel];
for (const panel of panels) {
  panel.addEventListener("toggle", (e) => {
    if (/** @type {ToggleEvent} */ (e).newState !== "closed" || settings.open || panels.some((p) => p.matches(":popover-open"))) return;
    // The button that opened this one is in another panel, so the browser does not go back to it.
    if (panel === pastePanel && document.activeElement === document.body) get("keys-open", HTMLElement).focus();
    backToScreen();
  });
}

/** A computer that changes its screen has no signal for a moment. Only what stays longer than this is shown. */
const SETTLE = 2000;
/** So long the device can take for one more try to find the size. */
const TRY = 10_000;
/** What is shown, and what comes when it stays. */
let [shown, coming] = ["", ""];
let settling = 0;

const rate = document.createElement("span");
// The line is read aloud when it changes, and this changes all the time.
rate.setAttribute("aria-hidden", "true");

/** @param {import("./live.js").State} state */
function showState(state) {
  const now = JSON.stringify([state, state === "wrong-size" && live.signal.wrong]);
  const waits = state === "no-signal" || state === "wrong-size" || (state === "looking" && !peek.card.hidden);
  if (waits && now !== shown) {
    showControl(live.control);
    if (now === coming) return;
    clearTimeout(settling);
    coming = now;
    settling = setTimeout(() => drawState(live.state), state === "looking" && shown.includes("wrong-size") ? TRY : SETTLE);
    return;
  }
  drawState(state);
}

/** What the eyes say. @returns {import("./peek.js").Texts} */
function wrongTexts() {
  const { what = "signal", width = 0, height = 0, fps = 0, instead = [1920, 1080] } = live.signal.wrong ?? {};
  const size = width ? `${width} \u00d7 ${height}` : "";
  const kind = { size: "This screen size", rate: "This refresh rate", signal: "This video signal" }[what];
  return {
    asleep: false,
    size: size && what === "rate" && fps ? `${size}, ${fps} Hz` : size,
    what: `${kind} does not work yet`,
    advice: `Set the computer to ${instead[0]} \u00d7 ${instead[1]}${what === "size" ? "" : " with 60 Hz"}.`,
  };
}

/** @param {import("./live.js").State} state */
function drawState(state) {
  clearTimeout(settling);
  coming = "";
  shown = JSON.stringify([state, state === "wrong-size" && live.signal.wrong]);
  const { width, height } = live.signal;
  const eyes = state === "no-signal"
    ? { asleep: true, size: "No signal", what: "The computer sends no picture", advice: "Turn it on or wake it, and check the HDMI cable." }
    : state === "wrong-size" ? wrongTexts() : null;
  if (eyes) peek.show(eyes);
  else peek.hide();
  /** @type {Record<typeof state, string>} */
  const texts = {
    connecting: "Connecting\u2026",
    live: "",
    looking: "Looking for a signal\u2026",
    stuck: "The video hardware of the device does not answer. Restart the device. Keyboard and mouse still work.",
    "no-signal": "",
    "no-picture": `The computer sends a signal, but no picture arrives.`,
    "wrong-size": "",
    lost: "Connection lost. Trying again\u2026",
    full: "Too many pages are open, or an administrator needed this place. Close a page and try again.",
    login: "",
    rights: "",
    unsupported: "This network blocks live video, and this browser cannot show it another way. Try Chrome, Edge or Safari.",
  };
  if (state === "login") {
    show(login);
    return;
  }
  // Somebody changed what this user may do.
  if (state === "rights") {
    start();
    return;
  }
  notice.hidden = state === "live" || eyes !== null;
  showControl(live.control);
  noticeText.textContent = texts[state];
  noticeButton.hidden = state !== "full" && state !== "unsupported";
  const more = document.createElement("span");
  more.className = "more";
  more.append(rate, live.why ? `, without WebRTC: ${NO_WEBRTC[live.why]}${live.why === "udp" ? ` ${live.port}` : ""}` : "");
  statusLine.replaceChildren(...(state === "live" && width ? [`${width} \u00d7 ${height}`, more] : []));
}

/** @type {Record<import("./live.js").Why, string>} */
const NO_WEBRTC = {
  none: "this browser does not have it, or it is switched off",
  refused: "the device could not use what this browser offers",
  answer: "this browser could not use the answer of the device",
  udp: "no connection over UDP port",
  picture: "its picture did not appear",
};

// The rate of what arrives here. The signal of the computer can have another one.
let counted = { way: "", pictures: 0, at: 0 };
setInterval(() => {
  const now = { way: live.way, pictures: live.pictures(), at: performance.now() };
  const [before, more] = [counted, now.pictures - counted.pictures];
  // A page that nobody sees may not draw.
  counted = document.hidden || !live.shown ? { way: "", pictures: 0, at: 0 } : now;
  if (counted.way && before.way === now.way && more >= 0) {
    rate.textContent = `, ${Math.round((1000 * more) / (now.at - before.at))} pictures per second`;
  } else {
    rate.textContent = "";
  }
}, 2000);

noticeButton.addEventListener("click", () => live.start());

get("fullscreen", HTMLButtonElement).addEventListener("click", async () => {
  if (document.fullscreenElement) return document.exitFullscreen();
  await livePage.requestFullscreen().catch(() => {});
  // Where the browser allows it, Esc, Alt+Tab and the Windows key go to the computer too.
  const keyboard = /** @type {any} */ (navigator).keyboard;
  keyboard?.lock?.().catch(() => {});
  stage.focus();
});
document.addEventListener("fullscreenchange", () => {
  const word = livePage.querySelector("#fullscreen .word");
  if (word) word.textContent = document.fullscreenElement ? "Leave full screen" : "Full screen";
  nameTools();
});

// Where the bar shows only icons, the mouse finds the words. style.css knows this width too.
const icons = matchMedia("(max-width: 56rem)");
function nameTools() {
  for (const b of livePage.querySelectorAll(".tools button")) {
    if (icons.matches) b.setAttribute("title", b.querySelector(".word")?.textContent ?? "");
    else b.removeAttribute("title");
  }
}
icons.addEventListener("change", nameTools);
nameTools();

// The keyboard of a phone writes into a hidden field.
get("keyboard", HTMLButtonElement).addEventListener("click", () => typing.focus());
typing.addEventListener("beforeinput", (e) => {
  // What cannot be stopped here is handled after it was written.
  if (!e.cancelable) return;
  if (e.inputType === "insertLineBreak" || e.inputType === "insertParagraph") input.press(0, KEYS.Enter);
  else if (e.inputType.startsWith("deleteContentBackward")) input.press(0, KEYS.Backspace);
  else if (e.inputType === "insertText" && e.data) input.type(e.data);
  else return;
  e.preventDefault();
});
typing.addEventListener("input", (e) => {
  // Text from suggestions arrives only after it was written.
  if (e instanceof InputEvent && !e.isComposing && typing.value.trim()) input.type(typing.value.slice(1));
  resetTyping();
});
typing.addEventListener("compositionend", () => setTimeout(() => {
  if (typing.value.length > 1) input.type(typing.value.slice(1));
  resetTyping();
}));
/** Something must be in the field, or a phone does not report the delete key. */
function resetTyping() {
  if (document.activeElement === typing && typing.value === " ") return;
  typing.value = " ";
}
typing.addEventListener("focus", resetTyping);

// ---- Who controls the computer, and its power ----

/** So long the page says that a program is done. */
const DONE = 8000;
/** The program that controls the computer now, or did until a moment ago. */
let program = "";
let isDone = false;
let doneTimer = 0;

/** @param {import("./live.js").Who | null} who */
const called = (who) => who?.name || "The program";

/** Remembers for a moment that a program let go. @param {import("./live.js").Control} control */
function noteDone({ taken, who }) {
  if (taken) {
    // When another person has control now, that says more.
    program = who?.program ? called(who) : "";
    isDone = false;
    clearTimeout(doneTimer);
  } else if (program && !isDone) {
    isDone = true;
    doneTimer = setTimeout(() => {
      program = "";
      isDone = false;
      showControl(live.control);
    }, DONE);
  }
}

/** Names are text of strangers. Each has its own element, so that it cannot change the direction of ours. @param {string} name @param {string} text @param {string} [token] */
function sayControl(name, text, token = "") {
  const parts = { "watching-name": name, "watching-text": token ? `${text} (token \u201c` : text, "watching-token": token, "watching-end": token ? "\u201d)." : "." };
  for (const [id, part] of Object.entries(parts)) {
    const e = get(id, HTMLElement);
    if (e.textContent !== part) e.textContent = part;
  }
}

/** @param {import("./live.js").Who | null} who */
function sayWho(who) {
  if (who?.program && who.token && !who.name) sayControl("", "A program controls the computer", who.token);
  else if (who?.program) sayControl(who.name ?? "A program", " controls the computer", who.token);
  else if (who?.own) sayControl("", "You control the computer in another browser");
  else sayControl(who?.name ?? "Somebody else", " controls the computer");
}

/** @param {import("./live.js").Control} control */
function showControl(control) {
  const { mine, taken, who, ready, power, supply, usb, locks, drive: inDrive, quality } = control;
  showQuality(quality, mine);
  // While there is no connection the other texts say enough.
  const connected = !["connecting", "lost", "full", "login"].includes(live.state) || taken;
  const works = mine && ready;
  const controls = ["input", "power", "drive", "settings"].some(may);
  if (!mine) input.forget();
  if (connected) noteDone(control);
  const watching = get("watching", HTMLElement);
  watching.hidden = (works && !isDone) || !connected || !controls;
  watching.classList.toggle("program", Boolean(taken && who?.program));
  if (mine && !ready) sayControl("", "Keyboard and mouse do not work at the moment, so what you type is lost. Gluur is starting them again");
  else if (taken) sayWho(who);
  else if (isDone) sayControl(program, mine ? " is done. You control the computer again" : " is done. Nobody controls the computer");
  else sayControl("", "Nobody controls the computer");
  const take = get("take-control", HTMLButtonElement);
  take.hidden = mine;
  take.textContent = taken && who?.program ? "Take control back" : "Take control";
  get("drive-open", HTMLButtonElement).disabled = !works && !may("images");
  board.follow(works && may("input") && Boolean(usb), locks);
  followPaste(works && may("input") && Boolean(usb), locks?.caps);
  get("caps-on", HTMLElement).hidden = !locks?.caps;
  for (const id of ["keyboard", "keys-open", "paste-back", "power-open"]) get(id, HTMLButtonElement).disabled = !works;
  for (const id of ["keyboard", "keys-open", "paste-back"]) get(id, HTMLButtonElement).hidden = !usb;
  const usbTexts = {
    none: "Keyboard and mouse for the computer are not set up on this device.",
    unplugged: "The computer does not see the keyboard and mouse. It is off, or the USB cable is not connected.",
    asleep: "The computer sleeps. Press a key to wake it.",
    quiet: "The computer does not read the keyboard yet, so keys are lost. It may still be starting.",
    ready: "",
  };
  const usbText = usbTexts[usb ?? "none"];
  const usbLine = get("usb", HTMLElement);
  usbLine.hidden = !works || !may("input") || !usbText || live.state !== "live";
  if (usbLine.textContent !== usbText) usbLine.textContent = usbText;
  get("power-open", HTMLButtonElement).hidden = !power && !supply;
  get("drive-open", HTMLButtonElement).hidden = !inDrive && may("watch");
  // Who has no control can only upload and delete.
  drive.show(works ? inDrive : null);
  if (!works && !may("images")) drivePanel.hidePopover();
  if (!works) keysPanel.hidePopover();
  if (!works || (!power && !supply)) return powerPanel.hidePopover();
  showSupply(supply);
  get("power-buttons", HTMLElement).hidden = !power;
  if (!power) {
    if (asked) askPress(undefined);
    return;
  }

  for (const [id, there] of /** @type {const} */ ([["power-short", power.button], ["power-long", power.button], ["power-reset", power.reset]])) {
    get(id, HTMLButtonElement).hidden = !there;
  }
  const busy = power.pressing || power.waiting;
  const { computer } = power;
  get("power-state", HTMLElement).textContent = { unknown: "Computer: unknown", on: "Computer on", off: "Computer off", blinking: "Computer asleep" }[computer];
  get("power-lamp", HTMLElement).classList.toggle("lit", computer === "on");
  get("power-doing", HTMLElement).textContent = power.pressing ? { short: "Pressing\u2026", long: "Holding\u2026", reset: "Resetting\u2026" }[power.pressing]
    : power.waiting ? "Wait a moment" : "";
  const hint = { unknown: "Gluur cannot see whether the computer is on.", on: "", off: "", blinking: "The power light blinks, so it probably sleeps." }[computer];
  get("power-hint", HTMLElement).textContent = hint;
  get("power-hint", HTMLElement).hidden = !hint;
  get("power-short", HTMLButtonElement).title = {
    unknown: "Turns the computer on, or asks it to shut down.",
    on: "Asks the computer to shut down.",
    off: "Turns the computer on.",
    blinking: "Wakes the computer.",
  }[computer];
  const harmless = computer === "off" || computer === "blinking";
  get("power-short", HTMLButtonElement).querySelector("svg")?.setAttribute("class", harmless ? "go" : "warn");
  for (const id of ["power-short", "power-reset", "power-long", "power-yes"]) get(id, HTMLButtonElement).disabled = Boolean(busy);
}
get("take-control", HTMLButtonElement).addEventListener("click", () => {
  // Then the program is not done: somebody has stopped it.
  program = "";
  live.takeControl();
  backToScreen();
});

/** What the person wants the supply to be, until it is so. @type {boolean | undefined} */
let wantsSupply;
let supplyTimer = 0;

/** @param {import("./live.js").Supply | null} supply */
function showSupply(supply) {
  get("supply", HTMLElement).hidden = !supply;
  if (!supply || supply.on === wantsSupply) wantsSupply = undefined;
  if (!supply || supply.on === false) askSupply(false);
  if (!supply) return;
  const { on, volts, amps, watts, after } = supply;
  get("supply-state", HTMLElement).textContent = on === null ? "Power: unknown" : on ? "On" : "Off";
  get("supply-lamp", HTMLElement).classList.toggle("lit", on === true);
  get("supply-blind", HTMLElement).hidden = on !== null;
  const n = (/** @type {number} */ v, /** @type {number} */ digits) => (Math.abs(v) / 1000).toFixed(digits);
  get("supply-measured", HTMLElement).hidden = on === null;
  get("supply-measured", HTMLElement).textContent = `${n(volts, 2)} V \u00b7 ${n(amps, 2)} A \u00b7 ${n(watts, 1)} W`;
  // Without the meter both are there.
  for (const [id, there] of /** @type {const} */ ([["supply-on", on !== true], ["supply-off", on !== false]])) {
    const button = get(id, HTMLButtonElement);
    button.disabled = wantsSupply !== undefined;
    button.hidden = !there;
  }
  get("supply-after-part", HTMLElement).hidden = !after;
  const select = get("supply-after", HTMLSelectElement);
  if (after && document.activeElement !== select) select.value = after;
  get("supply-after-now", HTMLElement).textContent = select.selectedOptions[0]?.text ?? "";
}

/** @param {boolean} ask */
function askSupply(ask) {
  const part = get("supply-confirm", HTMLElement);
  if (part.hidden === !ask) return;
  part.hidden = !ask;
  get("supply-choices", HTMLElement).hidden = ask;
  if (ask) get("supply-no", HTMLButtonElement).focus();
}

/** @param {boolean} on */
function switchSupply(on) {
  askSupply(false);
  wantsSupply = on;
  live.supply(on);
  clearTimeout(supplyTimer);
  // The device may refuse it, when somebody switches very often.
  supplyTimer = setTimeout(() => {
    wantsSupply = undefined;
    showSupply(live.control.supply);
  }, 4000);
  showSupply(live.control.supply);
}
get("supply-on", HTMLButtonElement).addEventListener("click", () => switchSupply(true));
get("supply-off", HTMLButtonElement).addEventListener("click", () => askSupply(true));
get("supply-yes", HTMLButtonElement).addEventListener("click", () => switchSupply(false));
get("supply-no", HTMLButtonElement).addEventListener("click", () => askSupply(false));
get("supply-after", HTMLSelectElement).addEventListener("change", () => {
  const select = get("supply-after", HTMLSelectElement);
  live.cut(/** @type {"off" | "on" | "same"} */ (select.value));
  // From now on it shows what the board says.
  select.blur();
});

/** @type {import("./live.js").Press | undefined} The press that the person still has to confirm. */
let asked;

/** @param {import("./live.js").Press | undefined} press */
function askPress(press) {
  asked = press;
  get("power-choices", HTMLElement).hidden = Boolean(press);
  get("power-confirm", HTMLElement).hidden = !press;
  if (!press) return;
  const texts = {
    short: ["Press the power button? The computer may shut down.", "Press"],
    long: ["Hold the power button? This cuts the power, and unsaved work is lost.", "Hold"],
    reset: ["Press the reset button? The computer restarts at once, and unsaved work is lost.", "Reset"],
  };
  get("power-question", HTMLElement).textContent = texts[press][0];
  get("power-yes", HTMLButtonElement).textContent = texts[press][1];
  get("power-no", HTMLButtonElement).focus();
}
get("power-short", HTMLButtonElement).addEventListener("click", () => {
  // To turn it on does no harm.
  if (live.control.power?.computer === "off") live.press("short");
  else askPress("short");
});
get("power-long", HTMLButtonElement).addEventListener("click", () => askPress("long"));
get("power-reset", HTMLButtonElement).addEventListener("click", () => askPress("reset"));
get("power-no", HTMLButtonElement).addEventListener("click", () => askPress(undefined));
get("power-yes", HTMLButtonElement).addEventListener("click", () => {
  if (asked) live.press(asked);
  askPress(undefined);
});
powerPanel.addEventListener("beforetoggle", () => {
  askPress(undefined);
  askSupply(false);
});

// ---- The virtual drive ----

const drive = new DrivePanel({
  may,
  insert: (name, cd) => live.insert(name, cd),
  eject: (force) => live.eject(force),
  login: () => show(login),
});
drivePanel.addEventListener("beforetoggle", (e) => {
  if (/** @type {ToggleEvent} */ (e).newState === "open") {
    drive.load();
    followCard();
  }
});

// ---- The quality of the video ----

/** @type {import("./live.js").Quality[]} */
const QUALITIES = ["sharp", "smooth", "slow"];

/** @param {import("./live.js").Quality | null} quality @param {boolean} mine this page may choose */
function showQuality(quality, mine) {
  // Without a connection nobody knows, so the last choice stays, but it cannot be changed.
  if (quality) for (const q of QUALITIES) get(`quality-${q}`, HTMLInputElement).checked = q === quality;
  if (quality) get("quality", HTMLElement).hidden = false;
  else if (live.state === "live") get("quality", HTMLElement).hidden = true;
  get("quality-choice", HTMLFieldSetElement).disabled = !mine;
  get("quality-watching", HTMLElement).hidden = mine;
}
for (const q of QUALITIES) get(`quality-${q}`, HTMLInputElement).addEventListener("change", () => live.choose(q));

// ---- Special keys ----

for (const [name, modifiers, key] of COMBINATIONS) {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = name;
  b.addEventListener("click", () => input.press(modifiers, key));
  get("combos", HTMLElement).append(b);
}
/** @type {[HTMLButtonElement, number][]} */
const holdButtons = HOLDS.map(([name, bit]) => {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = name;
  b.addEventListener("click", () => input.onhold(input.hold ^= bit));
  get("holds", HTMLElement).append(b);
  return [b, bit];
});
input.onhold = (/** @type {number} */ hold) => {
  for (const [b, bit] of holdButtons) b.setAttribute("aria-pressed", String((hold & bit) !== 0));
};
input.onhold(0);

get("capture", HTMLButtonElement).addEventListener("click", () => {
  keysPanel.hidePopover();
  stage.focus();
  input.capture().catch(() => {});
});
if (!("requestPointerLock" in stage)) get("capture-part", HTMLElement).hidden = true;

// ---- Settings ----

setSettings({ ready: () => !livePage.hidden, load: loadSettings });

function loadSettings() {
  listSessions();
  listPasskeys();
  closeCodes();
  showCodes();
  closeToken();
  showTokens(may("settings"));
  showPanel(may("settings"));
  showMouse(may("settings"));
  showUsbSpeed(may("settings"));
  showTime(may("settings"));
  if (may("users")) listUsers();
  else showSsh(false);
  showHostname(isAdministrator());
  showUsbDrive(isAdministrator());
  showReset(isAdministrator());
  closeUser();
  openUpdate("");
  if (may("updates")) showVersion();
  closeNetwork();
  if (may("settings")) {
    showCertificate();
    showNetwork().then(fillNetwork);
  }
  for (const d of settings.querySelectorAll("details")) d.open = false;
}
get("settings-open", HTMLButtonElement).addEventListener("click", () => openSettings());

/** Somebody who comes with new network settings must confirm them, so show that at once. */
async function confirmNetwork() {
  if (!may("settings") || (await showNetwork()) !== "trial" || settings.open || livePage.hidden) return;
  openSettings("network");
}

/** An update that did not stay is shown once, because nobody would look for that. */
async function aboutUpdates() {
  const failed = await hasFailed();
  // Somebody who has pressed the button sees what came of it.
  const arrived = hasArrived();
  if ((failed || arrived) && !settings.open && !livePage.hidden) {
    openSettings("updates");
  }
}

for (const [id, send] of /** @type {const} */ ([["wired", sendWired], ["wifi", sendWifi], ["wifi-off", sendWifiOff]])) {
  onSubmit(get(id, HTMLFormElement), async () => {
    const text = await send();
    if (!text) closeNetwork();
    return text;
  });
}

/** A short name for a browser, from what it says about itself. @param {string} agent */
function browserName(agent) {
  /** @param {[RegExp, string][]} list */
  const first = (list) => list.find(([r]) => r.test(agent))?.[1];
  const browser = first([[/Edg/, "Edge"], [/Firefox|FxiOS/, "Firefox"], [/Chrome|CriOS/, "Chrome"], [/Safari/, "Safari"]]);
  const system = first([[/iPhone/, "iPhone"], [/iPad/, "iPad"], [/Android/, "Android"], [/Windows/, "Windows"], [/Mac OS/, "Mac"], [/Linux/, "Linux"]]);
  return [browser || "Unknown browser", system].filter(Boolean).join(" on ");
}

async function listSessions() {
  const text = get("sessions-problem", HTMLElement);
  const r = await call("GET", "/api/sessions");
  if (r.error === "login") return show(login);
  text.textContent = r.ok ? "" : problem(r, "");
  if (!r.ok) return;
  const items = r.data.map((/** @type {any} */ s) => {
    const name = browserName(s.browser);
    const kind = / on (iPhone|iPad|Android)$/.test(name) ? "phone-row" : "computer-row";
    const row = /** @type {DocumentFragment} */ (get(kind, HTMLTemplateElement).content.cloneNode(true));
    const ago = (/** @type {number} */ t) => (t < 60 ? "just now" : `${duration(t)} ago`);
    /** @type {HTMLElement} */ (row.querySelector("bdi")).textContent = name;
    /** @type {HTMLElement} */ (row.querySelector(".mark")).hidden = !s.current;
    const seen = s.current ? "" : `last used ${ago(s.seen)}, `;
    /** @type {HTMLElement} */ (row.querySelector("small")).textContent = `${s.address}, ${seen}logged in ${ago(s.created)}`;
    const b = /** @type {HTMLButtonElement} */ (row.querySelector("button"));
    // For this one there is the button in the menu.
    b.hidden = s.current;
    b.setAttribute("aria-label", `Log out ${name} at ${s.address}`);
    b.addEventListener("click", async () => {
      b.disabled = true;
      await call("DELETE", `/api/sessions/${s.id}`);
      listSessions();
    });
    return row;
  });
  get("sessions", HTMLElement).replaceChildren(...items);
}

onSubmit(get("password", HTMLFormElement), async () => {
  if (value("password-new") !== value("password-again")) return "The new passwords are not the same.";
  const r = await call("POST", "/api/password", { old: value("password-old"), new: value("password-new"), others: get("password-others", HTMLInputElement).checked });
  if (r.error === "login") show(login);
  if (!r.ok) return problem(r, "The current password is not right.");
  // The old session ended, also for the open connection.
  settings.close();
  openLive();
  return "";
});

get("password-others", HTMLInputElement).addEventListener("change", (e) => {
  get("password-stay", HTMLElement).hidden = /** @type {HTMLInputElement} */ (e.target).checked;
});
get("password", HTMLFormElement).addEventListener("reset", () => {
  get("password-stay", HTMLElement).hidden = true;
});

/** @type {string[]} The ids of the passkeys. */
let passkeys = [];

async function listPasskeys() {
  const text = get("passkeys-problem", HTMLElement);
  const no = obstacle();
  get("passkeys-obstacle", HTMLElement).textContent = no;
  get("passkeys-obstacle", HTMLElement).hidden = !no;
  get("passkey-new", HTMLElement).hidden = Boolean(no);
  if (no) passkeyForm(false);
  const r = await call("GET", "/api/passkeys");
  if (r.error === "login") return show(login);
  text.textContent = r.ok ? "" : problem(r, "");
  if (!r.ok) return;
  passkeys = r.data.map((/** @type {any} */ p) => p.id);
  get("passkey-login", HTMLElement).hidden = Boolean(no) || !r.data.some((/** @type {any} */ p) => p.site === location.hostname);
  showPasskeys(r.data, async (id) => {
    const gone = await call("DELETE", `/api/passkeys/${id}`);
    await listPasskeys();
    if (!gone.ok && gone.error !== "gone") text.textContent = problem(gone, "");
  });
}

onSubmit(get("passkey", HTMLFormElement), async () => {
  const r = await addPasskey(value("passkey-name"), value("passkey-password"), passkeys, me);
  if (typeof r === "string") return r;
  if (r.error === "login") show(login);
  if (!r.ok) return problem(r, "The password is not right.");
  await listPasskeys();
  passkeyForm(false);
  return "";
});
get("passkey-new", HTMLButtonElement).addEventListener("click", () => passkeyForm(get("passkey", HTMLFormElement).hidden));
get("passkey-cancel", HTMLButtonElement).addEventListener("click", () => passkeyForm(false));

/** The clock of the browser counts, because the browser decides. @param {{ from: number, until: number }} about */
function certificateProblem({ from, until }) {
  const now = Date.now() / 1000;
  const days = Math.floor((until - now) / 86400);
  if (now < from) return "It is not valid yet.";
  if (now > until) return "It is no longer valid.";
  return days > 21 ? "" : days > 1 ? `It ends in ${days} days.` : "It ends very soon.";
}

/** @param {{ name: string, names: string[], more: number, from: number, until: number } | null} about */
function showCertificateAbout(about) {
  get("certificate-about", HTMLElement).hidden = !about;
  if (!about) return;
  get("certificate-name", HTMLElement).textContent = about.name || "None";
  const names = about.names.flatMap((name, i) => {
    const e = document.createElement("bdi");
    e.textContent = name;
    return i ? [", ", e] : [e];
  });
  get("certificate-names", HTMLElement).replaceChildren(...(names.length ? names : ["No name, so browsers do not accept it"]), about.more ? ` and ${about.more} more` : "");
  /** @param {number} time */
  const day = (time) => new Date(time * 1000).toLocaleDateString(undefined, { dateStyle: "medium", timeZone: "UTC" });
  get("certificate-dates", HTMLElement).textContent = `${day(about.from)} to ${day(about.until)}`;
  get("certificate-late", HTMLElement).textContent = certificateProblem(about);
}

async function showCertificate() {
  const r = await call("GET", "/api/certificate");
  if (!r.ok) return;
  get("certificate-state", HTMLElement).textContent = r.data.own
    ? "Browsers show no warning when they trust it and it is for the name in the address bar."
    : `This device made its own certificate, so browsers show a warning. ${isAdministrator() ? "If you have one for the name of this device, choose it here." : "An administrator can choose another one."}`;
  get("certificate-renewed", HTMLElement).hidden = !r.data.renewed;
  get("certificate-title", HTMLElement).textContent = r.data.acme ? "From your ACME server" : r.data.own ? "Your own certificate" : "Made by this device";
  showCertificateAbout(r.data.about);
  // It has a short life, and the device gets the next one by itself. What is wrong with that stands below.
  if (r.data.acme) get("certificate-late", HTMLElement).textContent = "";
  get("certificate-reset-acme", HTMLElement).hidden = true;
  // A new line begins only after a colon, and copying gives exactly the fingerprint.
  const pairs = String(r.data.fingerprint).split(/(?<=:)/);
  get("certificate-print", HTMLElement).replaceChildren(...pairs.flatMap((pair) => [pair, document.createElement("wbr")]));
  // Everybody with the permission for the settings sees it.
  get("certificate-new", HTMLElement).hidden = !isAdministrator();
  get("certificate-remove", HTMLElement).hidden = !r.data.own || !isAdministrator();
  showAcme(isAdministrator());
}

/** One of the two forms, or none. @param {"certificate" | "certificate-reset" | ""} which */
function certificateForm(which) {
  for (const id of ["certificate", "certificate-reset"]) {
    const form = get(id, HTMLFormElement);
    form.hidden = id !== which;
    form.reset();
    /** @type {HTMLElement} */ (form.querySelector(".problem")).textContent = "";
  }
  get("certificate-new", HTMLElement).setAttribute("aria-expanded", String(which === "certificate"));
  if (which) get(which === "certificate" ? "certificate-files" : "certificate-reset-password", HTMLInputElement).focus();
}
get("certificate-new", HTMLButtonElement).addEventListener("click", () =>
  certificateForm(get("certificate", HTMLFormElement).hidden ? "certificate" : ""));
get("certificate-remove", HTMLButtonElement).addEventListener("click", () => certificateForm("certificate-reset"));
for (const id of ["certificate-cancel", "certificate-reset-cancel"]) get(id, HTMLButtonElement).addEventListener("click", () => certificateForm(""));

/** After another certificate the browser must connect again, and it may show a warning first. @param {import("./api.js").Reply} r */
function newCertificate(r) {
  if (r.error === "login") show(login);
  if (!r.ok) return problem(r, "The password is not right.");
  location.reload();
  return "";
}

onSubmit(get("certificate", HTMLFormElement), async () => {
  const files = [...(get("certificate-files", HTMLInputElement).files ?? [])];
  if (files.reduce((n, f) => n + f.size, 0) > 32000) return "These files are too large for a certificate and a key.";
  const text = (await Promise.all(files.map((f) => f.text()))).join("\n");
  return newCertificate(await call("POST", "/api/certificate", { text, password: value("certificate-password") }));
});

onSubmit(get("acme", HTMLFormElement), () => sendAcme(value("acme-password")));

onSubmit(get("certificate-reset", HTMLFormElement), async () =>
  newCertificate(await call("POST", "/api/certificate/reset", { password: value("certificate-reset-password") })));

/** Another version or another system starts. @param {string} title @param {string} text @param {boolean} system @param {boolean} [long] as long as it takes */
async function restarting(title, text, system, long = false) {
  get("restart-title", HTMLElement).textContent = title;
  get("restart-text", HTMLElement).textContent = text;
  get("restart-bar", HTMLElement).hidden = false;
  get("restart-button", HTMLElement).hidden = true;
  show(restart);
  // The other version has another page too.
  while (!(await restarted(system))) {
    if (long) continue;
    get("restart-title", HTMLElement).textContent = "The device does not answer yet";
    get("restart-text", HTMLElement).textContent = "If what is new does not work, the old one comes back by itself. That can take a few minutes and one more restart. Another version can also have another certificate: then load this page again, and your browser asks about it.";
    get("restart-bar", HTMLElement).hidden = true;
    get("restart-button", HTMLElement).hidden = false;
    return;
  }
  location.reload();
}
get("restart-button", HTMLButtonElement).addEventListener("click", () => location.reload());

/** @param {boolean} system */
function startsNew(system) {
  if (system) restarting("The device restarts with the new system\u2026", "That takes about a minute, and the computer keeps running. If the new system does not start, the old one comes back by itself.", true);
  else restarting("Starting the new version\u2026", "That takes some seconds. If the new version does not start, the old one comes back by itself.", false);
}

onSubmit(get("update", HTMLFormElement), async () => {
  const file = get("update-file", HTMLInputElement).files?.[0];
  if (!file) return "Choose a file.";
  const wrong = await explain();
  if (wrong) return wrong;
  const { problem, system } = await install(file, value("update-password"));
  if (!problem) startsNew(system);
  return problem;
});
get("update-file", HTMLInputElement).addEventListener("change", async () => {
  /** @type {HTMLElement} */ (get("update", HTMLFormElement).querySelector(".problem")).textContent = await explain();
});

onSubmit(get("back", HTMLFormElement), async () => {
  const text = await goBack(value("back-password"), false);
  if (!text) restarting("Starting the version before\u2026", "That takes some seconds.", false);
  return text;
});

onSubmit(get("system-back", HTMLFormElement), async () => {
  const text = await goBack(value("system-back-password"), true);
  if (!text) restarting("The device restarts with the system before\u2026", "That takes about a minute, and the computer keeps running. If that system does not start, the one that ran until now comes back by itself.", true);
  return text;
});

get("look", HTMLButtonElement).addEventListener("click", async () => {
  const button = get("look", HTMLButtonElement);
  button.disabled = true;
  await lookNow();
  button.disabled = false;
});
get("news-install", HTMLButtonElement).addEventListener("click", () => installNew());
get("news-server", HTMLButtonElement).addEventListener("click", () => installNew(true));
setRestart(startsNew);
setDriveRestart(async (until) => {
  restarting("The device restarts as a USB drive\u2026", `This page is away ${until}. Then it loads again by itself.`, true, true);
});
setCardRestart(() => restarting("The device restarts\u2026", "That takes about a minute, and the computer keeps running.", true));
get("news-later", HTMLButtonElement).addEventListener("click", () => {
  later();
  backToScreen();
});
get("look-auto", HTMLInputElement).addEventListener("change", async () => {
  const box = get("look-auto", HTMLInputElement);
  box.disabled = true;
  const text = await setLook(box.checked);
  if (text) box.checked = !box.checked;
  box.disabled = false;
  get("look-error", HTMLElement).textContent = text;
});
// The device may have found something.
setInterval(() => {
  if (may("updates") && !livePage.hidden) refreshNews();
}, 3600000);

onSubmit(get("codes-new", HTMLFormElement), () => beginCodes(value("codes-new-password")));
onSubmit(get("codes-check", HTMLFormElement), () => turnOnCodes(value("codes-code")));
onSubmit(get("codes-renew", HTMLFormElement), () => newRecovery(value("codes-renew-password")));
onSubmit(get("codes-end", HTMLFormElement), () => turnOffCodes(value("codes-end-password")));
onSubmit(get("agents-allow", HTMLFormElement), () => letIn(true, value("agents-password")));
onSubmit(get("agents-off", HTMLFormElement), () => letIn(false, ""));
onSubmit(get("token", HTMLFormElement), () => addToken(may("settings")));
onSubmit(get("user", HTMLFormElement), sendUser);
onSubmit(get("reset-form", HTMLFormElement), async () => {
  const text = await eraseSettings(value("reset-password"));
  if (text) return text;
  get("restart-title", HTMLElement).textContent = "The device erases its settings\u2026";
  get("restart-text", HTMLElement).textContent = "It restarts for that, which takes one or two minutes. Then load this page again and make the new administrator. The device has a new certificate, so your browser warns. If the page does not come, look for the address of the device on its screen or in your router.";
  get("restart-bar", HTMLElement).hidden = true;
  get("restart-button", HTMLElement).hidden = false;
  // It must not look for the device by itself: until the restart the old page still answers.
  show(restart);
  return "";
});
onSubmit(get("hostname-form", HTMLFormElement), async () => {
  const said = await saveHostname(value("hostname-password"));
  if (said === null) showCertificate();
  return said;
});
onSubmit(get("memory-form", HTMLFormElement), () => eraseCard(value("memory-password")));
onSubmit(get("usb-drive-form", HTMLFormElement), () => openUsbDrive(value("usb-drive-password")));
onSubmit(get("ssh-on", HTMLFormElement), () => sshOn(value("ssh-password")));
onSubmit(get("ssh-off", HTMLFormElement), sshOff);
onSubmit(get("ssh-key", HTMLFormElement), () => sshAddKeys(value("ssh-key-password")));
onSubmit(get("ssh-key-gone", HTMLFormElement), () => sshRemoveKey(value("ssh-gone-password")));
onSubmit(get("ssh-take", HTMLFormElement), () => sshTake(value("ssh-take-password")));
// Another user may be the first administrator now, or none.
changed.addEventListener("change", () => showSsh(isAdministrator()));

get("logout", HTMLButtonElement).addEventListener("click", async () => {
  await call("POST", "/api/logout", {});
  show(login);
});

start();
