// @ts-check
// Names in certificates.

/** Whether a certificate with this name is good for an address. A star stands for one part of a name. @param {string} name @param {string} host */
export function isFor(name, host) {
  const here = host.replace(/^\[|\]$/g, "").toLowerCase();
  name = name.toLowerCase();
  return name === here || (name.startsWith("*.") && here.includes(".") && name.slice(1) === here.slice(here.indexOf(".")));
}
