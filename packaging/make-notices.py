#!/usr/bin/env python3
"""Collects the licence notices of every Rust library built into Loopsaver.
Run from the project folder: python3 packaging/make-notices.py"""
import glob, json, os, subprocess

packages, texts = {}, {}
for target in ("x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu"):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target]))
    byid = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo, seen = [meta["resolve"]["root"]], set()
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    for i in seen - {meta["resolve"]["root"]}:
        packages[(byid[i]["name"], byid[i]["version"])] = byid[i]

bare = []
for (name, version), p in sorted(packages.items()):
    root = os.path.dirname(p["manifest_path"])
    files = [f for pat in ("LICEN[CS]E*", "COPYING*", "NOTICE*", "UNLICENSE*", "fonts/*.txt", "fonts/*LICENSE*")
             for f in glob.glob(os.path.join(root, pat)) if os.path.isfile(f)]
    if not files:
        bare.append(f"{name} {version}")
    for f in sorted(set(files)):
        text = open(f, encoding="utf-8", errors="replace").read().strip().replace("\r\n", "\n")
        texts.setdefault(text, []).append(f"{name} {version}")

with open("packaging/licences/Rust-libraries.txt", "w", encoding="utf-8") as out:
    out.write("Rust libraries built into Loopsaver\n\n")
    for (name, version), p in sorted(packages.items()):
        out.write(f"  {name} {version}: {p['license']}  {p.get('repository') or ''}\n")
    out.write("\nThe Rust standard library is also included, under MIT or Apache 2.0.\n")
    for text, who in sorted(texts.items(), key=lambda t: t[1]):
        out.write("\n" + "=" * 78 + "\n" + ", ".join(sorted(set(who))) + "\n" + "-" * 78 + "\n" + text + "\n")
print(len(packages), "libraries,", len(texts), "notices; no notice file in:", ", ".join(bare) or "none")
