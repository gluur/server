// @ts-check
// Looks for newer versions in the browser, when somebody presses the button. If the owner wants it, the device does the same once a day by
// itself: see `crates/gluur-update/src/releases.rs`.
//
// Nobody signs the list, so it is not trusted. We take versions, names of boards and nothing else from it, show them as text, and make the
// link ourselves. An update still needs the right signature, which the device checks.

/** The only address outside of the device that the page may read. The same one is in the content security policy of the server. */
export const LIST = "https://gluur.github.io/updates.json";
/** The page about a version, with its files. */
const PAGE = "https://gluur.github.io/updates/#";
const SIZE = 65536;
const COUNT = 200;
const FORM = /^(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;

/** @typedef {{ kind: "system" | "server", version: string, server: string, link: string }} Release */
/** @typedef {{ board: string, version: string, system: string | null }} Device what `/api/update` says */

/** The parts of a version like 1.2.3-dev.4. What a build after a tag has behind a `+` does not count. @param {unknown} text */
function parse(text) {
  if (typeof text !== "string" || text.length > 48) return null;
  const m = FORM.exec(text);
  return m && { numbers: [m[1], m[2], m[3]].map(Number), before: m[4]?.split(".") ?? [] };
}

/** Whether `a` is newer than `b`, after the rules of semantic versions. @param {string} a @param {string} b */
export function isNewer(a, b) {
  const [x, y] = [parse(a.split("+")[0]), parse(b.split("+")[0])];
  if (!x || !y) return false;
  for (const i of [0, 1, 2]) {
    if (x.numbers[i] !== y.numbers[i]) return x.numbers[i] > y.numbers[i];
  }
  // 1.2.3 comes after 1.2.3-dev.4.
  if (!x.before.length || !y.before.length) return y.before.length > x.before.length;
  for (let i = 0; i < Math.max(x.before.length, y.before.length); i++) {
    const [p, q] = [x.before[i], y.before[i]];
    if (p === q) continue;
    if (p === undefined || q === undefined) return q === undefined;
    const [n, m] = [p, q].map((s) => (/^[0-9]+$/.test(s) ? Number(s) : null));
    if (n !== null && m !== null) return n > m;
    if (n !== null || m !== null) return n === null;
    return p > q;
  }
  return false;
}

/** The newest ones that this device can install: a system, a server, or both if the server is newer than that in the system.
 * @param {unknown} list @param {Device} device @returns {Release[]} */
export function news(list, device) {
  const all = /** @type {{ format?: unknown, releases?: unknown } | null} */ (list);
  if (typeof all !== "object" || all?.format !== 1 || !Array.isArray(all.releases)) throw new Error("not a list");
  /** @type {Partial<Record<"system" | "server", Release>>} */
  const best = {};
  for (const r of all.releases.slice(0, COUNT)) {
    if (typeof r !== "object" || r === null) continue;
    const { version, boards } = r;
    const kind = r.kind === "system" || r.kind === "server" ? /** @type {"system" | "server"} */ (r.kind) : null;
    if (!kind || !Array.isArray(boards) || !boards.includes(device.board)) continue;
    const server = kind === "system" ? r.server : version;
    const running = kind === "system" ? device.system : device.version;
    const [v, s] = [parse(version), parse(server)];
    if (!v || !s || !running) continue;
    // Somebody with a normal version does not want one that is not finished.
    if ((v.before.length || s.before.length) && !running.includes("-")) continue;
    if (!isNewer(version, running) || isNewer(device.version, server)) continue;
    const old = best[kind];
    if (!old || isNewer(version, old.version)) best[kind] = { kind, version, server, link: linkTo(version) };
  }
  const { system, server } = best;
  if (system && server && !isNewer(server.version, system.server)) return [system];
  return [system, server].filter((r) => r !== undefined);
}

/** The page about it. @param {string} version */
export const linkTo = (version) => PAGE + encodeURIComponent(version);

/** Reads the list. `null`: the site has none yet. @param {Device} device */
export async function look(device) {
  const r = await fetch(LIST, {
    cache: "no-store", credentials: "omit", referrerPolicy: "no-referrer", redirect: "error", signal: AbortSignal.timeout(20000),
  });
  if (r.status === 404) return null;
  if (!r.ok || !r.body) throw new Error("no list");
  const [reader, text] = [r.body.getReader(), new TextDecoder()];
  let [all, size] = ["", 0];
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.length;
    if (size > SIZE) {
      reader.cancel();
      throw new Error("the list is too long");
    }
    all += text.decode(value, { stream: true });
  }
  return news(JSON.parse(all), device);
}
