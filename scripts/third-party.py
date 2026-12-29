#!/usr/bin/env python3
"""Writes the licence texts of every crate that is built into the programs.

Usage: third-party.py TARGET > THIRD-PARTY.txt
"""
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).parent.parent


def texts(manifest, target):
    """The licence texts of all libraries in the programs or plugins of a workspace."""
    cmd = ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", str(manifest), "--filter-platform", target]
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
    out = []
    for p in sorted((packages[i] for i in used), key=lambda p: p["name"]):
        folder = pathlib.Path(p["manifest_path"]).parent
        # Fonts and tables within a library can have a licence of their own.
        files = sorted(folder.iterdir()) + (sorted((folder / "assets").iterdir()) if (folder / "assets").is_dir() else [])
        found = [f for f in files if f.is_file() and any(w in f.name.upper() for w in ("LICEN", "COPYING", "COPYRIGHT", "NOTICE"))]
        # Our own crates have none.
        if p["id"] in meta["workspace_members"] and not any(f.parent == folder for f in found):
            continue
        out += ["=" * 78, f"{p['name']} {p['version']}  ({p['license'] or p['license_file']})", p["repository"] or "", ""]
        for f in found:
            out += [f.read_text("utf-8", "replace").strip(), ""]
    return out


out = ["Hortobagy Commander is built with these libraries. The font comes from Terminus Font.", ""]
out += texts(ROOT / "Cargo.toml", sys.argv[1])
out += ["=" * 78, "The plugins are built with these libraries:", ""]
out += texts(ROOT / "plugins/Cargo.toml", "wasm32-unknown-unknown")
font = ROOT / "crates/gui/assets/FONT-LICENSE.txt"
out += ["=" * 78, "Terminus Font", "", font.read_text("utf-8")]
sys.stdout.buffer.write("\n".join(out).encode("utf-8"))
