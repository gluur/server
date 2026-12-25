// @ts-check
// The virtual drive: images on the device, uploads, and what is in the drive.

import { call, problem, sendPart } from "./api.js";
import { get } from "./dom.js";

/** @typedef {"image" | "cdSize" | "locked"} Problem */
/** @typedef {{ inserted: string | null, cd: boolean, problem: Problem | null, cdLimit: number, canForce: boolean }} Drive */
/** @typedef {{ name: string, size: number, received: number }} Image */

/** Bytes in one request. The device takes up to twice as many. */
const PART = 4 * 1024 * 1024;
const AGAIN = 3000;
/** Problems that go away by themselves. */
const PASSING = ["offline", "uploading", "place"];

const stateLine = get("drive-state", HTMLElement);
const ejectButton = get("drive-eject", HTMLButtonElement);
const forceButton = get("drive-force", HTMLButtonElement);
const list = get("images", HTMLElement);
const freeLine = get("images-free", HTMLElement);
const text = get("images-problem", HTMLElement);
const file = get("image-file", HTMLInputElement);
const chooseButton = get("image-choose", HTMLButtonElement);
const progress = get("upload", HTMLElement);
const bar = get("upload-bar", HTMLProgressElement);
const progressText = get("upload-text", HTMLElement);

/** @param {number} n */
export function bytes(n) {
  const units = ["bytes", "kB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000;
    i += 1;
  }
  return `${n.toFixed(i > 0 && n < 10 ? 1 : 0)} ${units[i]}`;
}

export class DrivePanel {
  /**
   * @param {{ may: (right: string) => boolean, insert: (name: string, cd: boolean) => void, eject: (force: boolean) => void, login: () => void }} actions
   */
  constructor(actions) {
    this.actions = actions;
    /** @type {Drive | null} */
    this.drive = null;
    /** @type {Image[]} */
    this.images = [];
    /** @type {AbortController | undefined} */
    this.upload = undefined;
    ejectButton.addEventListener("click", () => actions.eject(false));
    /** Whether the next click on the button does it. */
    this.sure = false;
    forceButton.addEventListener("click", () => {
      if (this.sure) return actions.eject(true);
      this.sure = true;
      forceButton.textContent = "Really force it: a program that reads the disk now can fail";
    });
    chooseButton.addEventListener("click", () => file.click());
    file.addEventListener("change", () => {
      const f = file.files?.[0];
      file.value = "";
      if (f) this.send(f);
    });
    get("upload-stop", HTMLButtonElement).addEventListener("click", () => this.upload?.abort());
    addEventListener("beforeunload", (e) => {
      if (this.upload) e.preventDefault();
    });
  }

  /** @param {Drive | null} drive */
  show(drive) {
    const old = JSON.stringify(this.drive);
    this.drive = drive;
    if (JSON.stringify(drive) === old) return;
    const is = !drive ? "" : drive.inserted ? `The computer sees ${drive.inserted} as a ${drive.cd ? "CD" : "USB disk"}.` : "The drive is empty.";
    const texts = {
      image: " The image could not be inserted.",
      cdSize: " The image is too small or too large for a CD.",
      locked: drive?.canForce
        ? " The computer has locked the drive. Linux does that with every CD. Eject it on the computer, or force it here."
        : " The computer has locked the drive. Linux does that with every CD. Eject it on the computer.",
    };
    stateLine.textContent = is + (drive?.problem ? texts[drive.problem] : "");
    ejectButton.hidden = !drive?.inserted;
    forceButton.hidden = !(drive?.canForce && drive.problem === "locked");
    this.sure = false;
    forceButton.textContent = "Force it out";
    this.draw();
  }

  async load() {
    const r = await call("GET", "/api/images");
    if (r.error === "login") return this.actions.login();
    if (!r.ok) {
      text.textContent = problem(r, "");
      return;
    }
    this.images = r.data.images;
    freeLine.textContent = `${bytes(r.data.free)} free on the device.`;
    this.draw();
  }

  draw() {
    list.replaceChildren(...this.images.map((i) => this.item(i)));
  }

  /** @param {Image} image */
  item(image) {
    const li = document.createElement("li");
    const about = document.createElement("div");
    const more = document.createElement("span");
    const whole = image.received === image.size;
    more.textContent = whole ? bytes(image.size)
      : `${bytes(image.received)} of ${bytes(image.size)}. Upload the same file again to go on.`;
    about.append(image.name, more);
    li.append(about);
    if (image.name === this.drive?.inserted) return li;
    /** @param {string} name @param {boolean} cd */
    const insert = (name, cd) => {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = name;
      b.setAttribute("aria-label", `${name} ${image.name}`);
      b.addEventListener("click", () => this.actions.insert(image.name, cd));
      li.append(b);
    };
    if (!this.actions.may("drive") || !this.drive) {
      // Only uploads and deletes.
    } else if (whole && image.name.toLowerCase().endsWith(".iso")) {
      // Many images of installers work both ways, and some only in one.
      const fits = image.size < (this.drive?.cdLimit ?? 0);
      if (fits) insert("As CD", true);
      else more.textContent += ". Too large for a CD.";
      insert("As disk", false);
    } else if (whole) {
      insert("Insert", false);
    }
    if (!this.actions.may("images")) return li;
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = "Delete";
    b.setAttribute("aria-label", `Delete ${image.name}`);
    let sure = false;
    b.addEventListener("click", async () => {
      if (!sure) {
        sure = true;
        b.textContent = "Really delete";
        b.setAttribute("aria-label", `Really delete ${image.name}`);
        return;
      }
      b.disabled = true;
      const r = await call("DELETE", `/api/images/${encodeURIComponent(image.name)}`);
      text.textContent = r.ok ? "" : problem(r, "");
      this.load();
    });
    li.append(b);
    return li;
  }

  /** @param {File} f */
  async send(f) {
    if (this.upload) return;
    this.upload = new AbortController();
    text.textContent = "";
    chooseButton.disabled = true;
    progress.hidden = false;
    const error = await this.sendAll(f, this.upload.signal);
    this.upload = undefined;
    chooseButton.disabled = false;
    progress.hidden = true;
    text.textContent = error;
    this.load();
  }

  /**
   * Returns the text of a problem, or nothing.
   * @param {File} f
   * @param {AbortSignal} stop
   */
  async sendAll(f, stop) {
    const about = { name: f.name, size: f.size, stamp: Math.max(0, Math.trunc(f.lastModified)) };
    const path = `/api/images/${encodeURIComponent(f.name)}`;
    /** @param {number} at @param {string} [trouble] */
    const show = (at, trouble) => {
      bar.value = at / Math.max(1, f.size);
      progressText.textContent = trouble || `${f.name}: ${bytes(at)} of ${bytes(f.size)}`;
    };
    show(0);
    for (;;) {
      let r = await call("POST", "/api/images", about);
      while (r.ok && !r.data.done && !stop.aborted) {
        const at = r.data.received;
        show(at);
        r = await sendPart(path, f.slice(at, at + PART), at, stop);
      }
      if (stop.aborted || r.ok) return "";
      if (r.error === "login") this.actions.login();
      if (!PASSING.includes(r.error)) return problem(r, "");
      show(bar.value * f.size, r.error === "uploading" ? "Another upload is going on. Waiting\u2026" : "Connection lost. Trying again\u2026");
      await new Promise((go) => setTimeout(go, AGAIN));
      if (stop.aborted) return "";
    }
  }
}
