#!/usr/bin/env python3
"""Writes the licence texts of every crate that is built into the programs.

Usage: third-party.py TARGET > THIRD-PARTY.txt
"""
import json
import pathlib
import subprocess
import sys

cmd = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", sys.argv[1]]
meta = json.loads(subprocess.run(cmd, check=True, stdout=subprocess.PIPE).stdout)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

# Follow normal dependencies only: build tools and test helpers are not in the programs.
todo, used = list(meta["workspace_members"]), set()
while todo:
    i = todo.pop()
    if i in used:
        continue
    used.add(i)
    for d in nodes[i]["deps"]:
        if any(k["kind"] is None for k in d["dep_kinds"]):
            todo.append(d["pkg"])

out = ["Hortobagy Commander is built with these libraries. The font comes from Terminus Font.", ""]
for p in sorted((packages[i] for i in used - set(meta["workspace_members"])), key=lambda p: p["name"]):
    out += ["=" * 78, f"{p['name']} {p['version']}  ({p['license'] or p['license_file']})", p["repository"] or "", ""]
    folder = pathlib.Path(p["manifest_path"]).parent
    for f in sorted(folder.iterdir()):
        name = f.name.upper()
        if f.is_file() and name.startswith(("LICEN", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE")):
            out += [f.read_text("utf-8", "replace").strip(), ""]
font = pathlib.Path(__file__).parent.parent / "crates/gui/assets/FONT-LICENSE.txt"
out += ["=" * 78, "Terminus Font", "", font.read_text("utf-8")]
sys.stdout.buffer.write("\n".join(out).encode("utf-8"))
