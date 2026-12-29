#!/usr/bin/env python3
"""Checks page/layouts.js against two public references: the Windows layouts in Unicode's CLDR 42, and the Linux ones of xkeyboard-config 2.42 with the
Compose table of libX11 1.8.10. Needs the internet, so it is not part of the normal checks. Run it after a change of the layouts."""

import json
import re
import sys
import unicodedata
import urllib.request
import xml.etree.ElementTree as xml
from pathlib import Path

CLDR = "https://raw.githubusercontent.com/unicode-org/cldr/release-42/keyboards/windows/"
XKB = "https://gitlab.freedesktop.org/xkeyboard-config/xkeyboard-config/-/raw/xkeyboard-config-2.42/symbols/"
X11 = "https://gitlab.freedesktop.org/xorg/lib/libx11/-/raw/libX11-1.8.10/"
WINDOWS = {"us": ["en"], "gb": ["en-GB"], "de": ["de"], "fr": ["fr"], "es": ["es"], "be": ["fr-BE", "nl-BE"]}
ROWS = [[f"E{i:02}" for i in range(13)], [f"D{i:02}" for i in range(1, 13)],
        [f"C{i:02}" for i in range(1, 13)], [f"B{i:02}" for i in range(11)]]
DEAD = {"dead_circumflex": "^", "dead_diaeresis": "¨", "dead_tilde": "~", "dead_acute": "´", "dead_grave": "`"}
MARKS = {"^": "\u0302", "¨": "\u0308", "~": "\u0303", "´": "\u0301", "`": "\u0300"}
# A dead key and a space give this one on both systems.
ALONE = "^~`"


def get(url):
    with urllib.request.urlopen(url, timeout=30) as r:
        return r.read().decode()


def windows(name):
    """Level and key to character, and what the dead keys do."""
    tree = xml.fromstring(re.sub(r"<!DOCTYPE[^>]*>", "", get(f"{CLDR}{name}-t-k0-windows.xml")))
    keys, dead = {}, {}
    for keymap in tree.iter("keyMap"):
        states = (keymap.get("modifiers") or "").split()
        level = 0 if not states else 1 if "shift" in " ".join(states).split("+") else None
        for s in states:
            parts = {p for p in s.split("+") if not p.endswith("?")}
            level = 0 if not parts else 1 if parts == {"shift"} else 2 if parts in ({"altR"}, {"ctrl", "alt"}) else level
            if parts in ({"altR"}, {"ctrl", "alt"}):
                break
        if level is None:
            continue
        for m in keymap.iter("map"):
            to = re.sub(r"\\u\{(\w+)\}", lambda x: chr(int(x[1], 16)), m.get("to"))
            keys.setdefault((level, m.get("iso")), to)
    for t in tree.iter("transform"):
        a, b = t.get("from"), t.get("to")
        if len(a) == 2:
            dead.setdefault(a[0], {})[a[1]] = b
    return keys, dead


def keysyms():
    names = {}
    for line in get(X11 + "nls/en_US.UTF-8/Compose.pre").splitlines():
        # Such as: <dead_acute> <e> : "é" eacute
        m = re.match(r'<(dead_\w+)>\s+<(\w+)>\s*:\s*"(.+?)"\s+(\w+)', line)
        if m:
            names[(m[1], m[2])] = m[3]
    return names


def symbol(name, table):
    if name in DEAD:
        return DEAD[name], True
    if len(name) == 1:
        return name, False
    if re.fullmatch(r"U[0-9A-F]{4,5}", name):
        return chr(int(name[1:], 16)), False
    return table.get(name), False


def linux(name, table):
    files = {}

    def section(file, wanted):
        text = files.setdefault(file, re.sub(r"//.*", "", get(XKB + file)))
        parts = re.split(r'xkb_symbols\s+"([^"]+)"', text)
        i = 1 if wanted is None else parts.index(wanted, 1)
        keys = {}
        for m in re.finditer(r'include\s+"(\w+)(?:\((\w+)\))?"|key\s+<(\w+)>\s*\{\s*(?:\[|.*?=\s*\[)?([^\]]*)\]', parts[i + 1]):
            if m[1]:
                if m[1] in ("latin", "us", "be", "fr", "es", "de", "gb"):
                    keys |= section(m[1], m[2])
            else:
                keys[m[3]] = [s.strip() for s in m[4].split(",")]
        return keys

    keys = {"LSGT": ["less", "greater", "bar"]} | section(name, None)
    result = {}
    for code, all_ in keys.items():
        code = {"TLDE": "E00", "BKSL": "C12", "LSGT": "B00"}.get(code, code[1:] if re.fullmatch(r"A[B-E]\d\d", code) else None)
        for level, s in enumerate(all_[:3]):
            if code:
                result[(level, code)] = symbol(s, table) + (s,)
    return result


def names():
    """The names of the characters, from the header that defines them."""
    text = get("https://gitlab.freedesktop.org/xorg/proto/xorgproto/-/raw/xorgproto-2024.1/include/X11/keysymdef.h")
    table = {}
    for m in re.finditer(r"#define XK_(\w+)\s+0x\w+\s*/\*[ (<]*U\+([0-9A-F]{4,6})", text):
        table.setdefault(m[1], chr(int(m[2], 16)))
    # An older name for the same one.
    table["masculine"] = "\u00ba"
    return table


def main():
    text = (Path(__file__).parent.parent / "page/layouts.js").read_text()
    layouts = json.loads(text[text.index("LAYOUTS = ") + 10:].rstrip().rstrip(";"))
    table, compose = names(), keysyms()
    faults = checked = 0

    def fault(*what):
        nonlocal faults
        faults += 1
        print("WRONG:", *what)

    for name, layout in layouts.items():
        code, _, only = name.partition("-")
        lin = linux(code, table)
        wins = [windows(w) for w in WINDOWS[code]]
        seen = set()
        for level, rows in enumerate(layout["keys"]):
            for row, codes in zip(rows, ROWS, strict=True):
                if len(row) != len(codes):
                    fault(name, level, row, "has a wrong length")
                    continue
                for c, key in zip(row, codes):
                    l, l_dead, l_name = lin.get((level, key), (None, False, None))
                    w = [(k.get((level, key)), k.get((level, key)) in d) for k, d in wins]
                    if c == " ":
                        if l and all(x == (l, l_dead) for x in w):
                            print("left out:", name, level, key, l, "dead" if l_dead else "")
                        continue
                    checked += 1
                    seen.add(c)
                    dead = c in layout["dead"]
                    if only != "linux" and any(x != (c, dead) for x in w):
                        fault(name, level, key, c, "on Windows it is", w)
                    if only != "windows" and (l, l_dead) != (c, dead):
                        fault(name, level, key, c, "on Linux it is", l_name)
        for d, pairs in layout["dead"].items():
            if d not in seen:
                fault(name, d, "has no key")
            mine = dict(zip(pairs[::2], pairs[1::2], strict=True))
            for base, c in mine.items():
                checked += 1
                if unicodedata.normalize("NFC", base + MARKS[d]) != c:
                    fault(name, d, base, c)
            if d in ALONE:
                mine[" "] = d
            for _, dead in wins:
                if only != "linux" and dead.get(d) != mine:
                    diff = {k: v for k, v in dead.get(d, {}).items() if mine.get(k) != v}
                    gone = {k: v for k, v in mine.items() if dead.get(d, {}).get(k) != v}
                    if gone:
                        fault(name, "the key", d, "does not do on Windows:", gone)
                    print("left out:", name, d, diff)
            if only != "windows":
                x = next(k for k, v in DEAD.items() if v == d)
                for base, c in mine.items():
                    if compose.get((x, "space" if base == " " else base)) != c:
                        fault(name, "the key", d, "with", base, "is on Linux", compose.get((x, "space" if base == " " else base)))
    print(f"{checked} checked, {faults} wrong")
    return bool(faults)


sys.exit(main())
