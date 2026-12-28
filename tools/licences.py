#!/usr/bin/env python3
"""Writes the licences of everything that is inside the program for one kind of processor, as they ask for:
   tools/licences.py <target>
Stops if a library has neither a licence text nor a known licence."""
import json, os, re, subprocess, sys

target = sys.argv[1]
top = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
run = lambda *a: subprocess.run(a, check=True, capture_output=True, text=True, cwd=top).stdout
data = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target))
packages = {p["id"]: p for p in data["packages"]}
nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
start = next(i for i, p in packages.items() if p["name"] == "gluur" and i in data["workspace_members"])
found, todo = set(), [start]
while todo:
    i = todo.pop()
    if i in found:
        continue
    found.add(i)
    # Not what only builds or tests it.
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

names = re.compile(r"^(licen[sc]e|copying|copyright|notice|unlicense)", re.I)
texts, bare = {}, []
for i in sorted(found, key=lambda i: (packages[i]["name"], packages[i]["version"])):
    p = packages[i]
    folder = os.path.dirname(p["manifest_path"])
    title = f'{p["name"]} {p["version"]} ({p["license"] or p["license_file"]})'
    files = [f for f in sorted(os.listdir(folder)) if names.match(f) and os.path.isfile(os.path.join(folder, f))]
    if not files and i in data["workspace_members"]:
        files, folder = ["LICENSE"], top
    # Letters that we took from others are a part of the program too.
    if i in data["workspace_members"] and os.path.isfile(font := os.path.join(os.path.dirname(p["manifest_path"]), "fonts", "LICENSE")):
        with open(font, encoding="utf-8") as t:
            texts.setdefault(t.read().strip(), []).append("The outlines of letters from the font Inter (OFL-1.1)")
    if not files:
        if not p["license"]:
            sys.exit(f"{title}: no licence")
        by = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"]) or "its authors"
        bare.append(f"{title}, by {by}: {p['repository'] or 'no address'}")
    for f in files:
        with open(os.path.join(folder, f), encoding="utf-8", errors="replace") as t:
            texts.setdefault(t.read().strip(), []).append(title)

# The C library that comes with Rust for musl.
root = run("rustc", "--print", "sysroot").strip()
with open(os.path.join(root, "share/doc/rust/licenses/MIT.txt"), encoding="utf-8") as t:
    text = t.read()
text = text[text.index("Permission is hereby granted"):].strip()
texts.setdefault("Copyright (c) 2005-2020 Rich Felker, et al.\n\n" + text, []).append("musl, the C library (MIT)")

line = "-" * 100
print("Gluur\n\nThis program contains the following parts. The licence of each one is below. Those of the standard library\nof Rust are in COPYRIGHT-library.html.gz.\n")
for text, titles in sorted(texts.items(), key=lambda x: (not any(t.startswith("gluur ") for t in x[1]), x[1][0].lower())):
    print(f"{line}\n" + "\n".join(dict.fromkeys(titles)) + f"\n{line}\n\n{text}\n")
if bare:
    print(f"{line}\nThese come without a file with their licence. The texts of the licences that they name are above.\n{line}\n")
    print("\n".join(bare))
