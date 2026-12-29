// @ts-check
// Keys as USB numbers (HID usage tables, keyboard page).

/** Bits for the keys that are sent as modifiers. */
export const MODIFIERS = /** @type {Record<string, number>} */ ({
  ControlLeft: 1, ShiftLeft: 2, AltLeft: 4, MetaLeft: 8,
  ControlRight: 16, ShiftRight: 32, AltRight: 64, MetaRight: 128,
});

/** @type {Record<string, number>} `KeyboardEvent.code` to USB number. */
export const KEYS = {
  Enter: 0x28, Escape: 0x29, Backspace: 0x2a, Tab: 0x2b, Space: 0x2c, Minus: 0x2d, Equal: 0x2e,
  BracketLeft: 0x2f, BracketRight: 0x30, Backslash: 0x31, Semicolon: 0x33, Quote: 0x34, Backquote: 0x35,
  Comma: 0x36, Period: 0x37, Slash: 0x38, CapsLock: 0x39,
  PrintScreen: 0x46, ScrollLock: 0x47, Pause: 0x48, Insert: 0x49, Home: 0x4a, PageUp: 0x4b,
  Delete: 0x4c, End: 0x4d, PageDown: 0x4e, ArrowRight: 0x4f, ArrowLeft: 0x50, ArrowDown: 0x51, ArrowUp: 0x52,
  NumLock: 0x53, NumpadDivide: 0x54, NumpadMultiply: 0x55, NumpadSubtract: 0x56, NumpadAdd: 0x57,
  NumpadEnter: 0x58, NumpadDecimal: 0x63, IntlBackslash: 0x64, ContextMenu: 0x65, NumpadEqual: 0x67,
  NumpadComma: 0x85, IntlRo: 0x87, KanaMode: 0x88, IntlYen: 0x89, Convert: 0x8a, NonConvert: 0x8b,
  Lang1: 0x90, Lang2: 0x91,
};
for (let i = 0; i < 26; i++) KEYS[`Key${String.fromCharCode(65 + i)}`] = 0x04 + i;
for (let i = 1; i <= 9; i++) KEYS[`Digit${i}`] = 0x1d + i;
for (let i = 1; i <= 9; i++) KEYS[`Numpad${i}`] = 0x58 + i;
for (let i = 1; i <= 12; i++) KEYS[`F${i}`] = 0x39 + i;
for (let i = 13; i <= 24; i++) KEYS[`F${i}`] = 0x5b + i;
KEYS.Digit0 = 0x27;
KEYS.Numpad0 = 0x62;

const SHIFT = 2;

/** @type {Map<string, [number, number]>} A character to modifiers and key, on a US keyboard. */
const LETTERS = new Map([[" ", [0, 0x2c]], ["\n", [0, 0x28]], ["\t", [0, 0x2b]]]);
for (let i = 0; i < 26; i++) {
  LETTERS.set(String.fromCharCode(97 + i), [0, 0x04 + i]);
  LETTERS.set(String.fromCharCode(65 + i), [SHIFT, 0x04 + i]);
}
[..."1234567890"].forEach((c, i) => LETTERS.set(c, [0, 0x1e + i]));
[..."!@#$%^&*()"].forEach((c, i) => LETTERS.set(c, [SHIFT, 0x1e + i]));
const SIGNS = [0x2d, 0x2e, 0x2f, 0x30, 0x31, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38];
[..."-=[]\\;'`,./"].forEach((c, i) => LETTERS.set(c, [0, SIGNS[i]]));
[..."_+{}|:\"~<>?"].forEach((c, i) => LETTERS.set(c, [SHIFT, SIGNS[i]]));

/** Whether a US keyboard has a key for exactly this one. @param {string} c */
export const hasKey = (c) => LETTERS.has(c);

/** @param {string} c */
export function letter(c) {
  // Phones like to type curly quotes and long dashes.
  const plain = { "\u2018": "'", "\u2019": "'", "\u201c": "\"", "\u201d": "\"", "\u2013": "-", "\u2014": "-", "\u00a0": " " };
  return LETTERS.get(plain[/** @type {keyof typeof plain} */ (c)] ?? c);
}

/** Buttons in the panel "Keys": name, modifiers, key. @type {[string, number, number][]} */
export const COMBINATIONS = [
  ["Ctrl+Alt+Del", 5, KEYS.Delete], ["Alt+Tab", 4, KEYS.Tab], ["Alt+F4", 4, KEYS.F4],
  ["Win", 8, 0], ["Win+L", 8, KEYS.KeyL], ["Win+R", 8, KEYS.KeyR],
  ["Esc", 0, KEYS.Escape], ["Tab", 0, KEYS.Tab], ["Enter", 0, KEYS.Enter],
  ["F2", 0, KEYS.F2], ["F8", 0, KEYS.F8], ["F12", 0, KEYS.F12],
  ["Print Screen", 0, KEYS.PrintScreen], ["Del", 0, KEYS.Delete], ["Ctrl+C", 1, KEYS.KeyC],
  ["\u2190 Left", 0, KEYS.ArrowLeft], ["\u2191 Up", 0, KEYS.ArrowUp], ["\u2192 Right", 0, KEYS.ArrowRight],
  ["Page Up", 0, KEYS.PageUp], ["\u2193 Down", 0, KEYS.ArrowDown], ["Page Down", 0, KEYS.PageDown],
];

/** @type {[string, number][]} */
export const HOLDS = [["Ctrl", 1], ["Shift", 2], ["Alt", 4], ["Win", 8]];
