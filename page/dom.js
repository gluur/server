// @ts-check

/**
 * @template {HTMLElement} T
 * @param {string} id
 * @param {new () => T} type
 * @returns {T}
 */
export function get(id, type) {
  const e = document.getElementById(id);
  if (!(e instanceof type)) throw new Error(`no ${id}`);
  return e;
}
