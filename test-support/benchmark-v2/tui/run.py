import json
import os
import random
import subprocess as sp
import sys
import tempfile
import time
from collections import Counter
from hashlib import sha256
from pathlib import Path

root = Path(__file__).resolve().parent
if not __debug__:
    raise SystemExit("Run qualification with Python assertions enabled")
repo = root.parents[2]
output = Path(sys.argv[1]).resolve()
if output.exists():
    raise SystemExit("Supply a new result file outside the checkout")
os.chdir(root)
os.environ.update(RUSTX_FC_SEED="757", RUSTX_FC_SCALE="1", CI="true")
base = "f6cbade13360c4171ad4bde8fdf8f3e1f8c98f3c"
public = repo / "test-support/benchmark-v2/public.tsv"
rows = [r.split("\t") for r in public.read_text().splitlines() if r.split("\t")[3] in ("draft", "uncertain")]
assert [r[3] for r in rows] == ["draft", "uncertain"]


def git(*args):
    return sp.check_output(["git", "-C", repo, *args]).decode().strip()


def digest(file):
    return sha256(Path(file).read_bytes()).hexdigest()


def version(cmd):
    return sp.check_output([cmd, "-v"], text=True).strip()


def save(file, data):
    Path(file).write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")


meta = {
    "node": version("node"),
    "pnpm": sp.check_output(["corepack", "pnpm@11.13.1", "-v"], text=True).strip(),
    "seed": 757,
    "limitSeconds": 1200,
    "publicSHA256": digest(public),
    "sha256": {
        p.name: digest(p)
        for p in sorted([*root.glob("*.patch"), *root.glob("*.mjs"), root / "run.py", root / "note.txt"])
    },
}
assert meta["node"].startswith("v24.")
rng = random.Random(757)
runs = []
result = {"meta": meta, "cells": {}, "runs": runs}
with tempfile.TemporaryDirectory() as tmp:
    os.environ["GIT_CEILING_DIRECTORIES"] = tmp
    for row in rows:
        case, affected, fixed = row[3], row[6], row[7]
        assert git("rev-parse", fixed + "^") == affected
        name, src, diagnosis = (
            ("startup", "app", "receipt-on-next-send")
            if case == "draft"
            else ("status", "components/status", "false-retention")
        )
        cells = result["cells"][case] = {}
        for pair in [("affected", "fixed"), ("port", "clean")]:
            dirs = {}
            for cell, rev in zip(pair, (affected, fixed) if pair[0] == "affected" else (base, base)):
                start = time.monotonic()
                d = Path(tmp) / case / cell
                d.mkdir(parents=True)
                dirs[cell] = tui = d / "tui"
                sp.run(
                    ["tar", "-xC", d],
                    input=sp.check_output(["git", "-C", repo, "archive", rev, "tui", "protocol/app-server"]),
                    check=True,
                )
                for package in ["tui", "protocol/app-server"]:
                    sp.run(
                        ["corepack", "pnpm@11.13.1", "install", "--frozen-lockfile", "--ignore-scripts"],
                        cwd=d / package,
                        check=True,
                    )
                if cell == "port":
                    sp.run(["git", "apply", root / f"{case}.port.patch"], cwd=d, check=True)
                files = [
                    f"tui/src/ui/{src}.ts",
                    "tui/pnpm-lock.yaml",
                    "protocol/app-server/pnpm-lock.yaml",
                    f"tui/test/{name}.test.ts",
                ]
                cells[cell] = {
                    "revision": rev,
                    "tree": git("rev-parse", rev + "^{tree}"),
                    "sha256": {f: digest(d / f) for f in files},
                    "setupMs": round((time.monotonic() - start) * 1000),
                }
            for repeat in [1, 2]:
                order = list(pair)
                rng.shuffle(order)
                for cell in order:
                    start = time.monotonic()
                    cmd = [
                        "/usr/bin/time",
                        "-f",
                        "%M",
                        "-o",
                        str(Path(tmp) / "rss"),
                        "timeout",
                        "-k",
                        "5",
                        "1200",
                        "corepack",
                        "pnpm@11.13.1",
                        "exec",
                        "node",
                        root / "witness.mjs",
                        case,
                        root / "note.txt",
                    ]
                    proc = sp.run(cmd, cwd=dirs[cell], capture_output=True, check=False)
                    wall = round((time.monotonic() - start) * 1000)
                    data = {
                        "case": case,
                        "cell": cell,
                        "repeat": repeat,
                        "exit": proc.returncode,
                        "wallMs": wall,
                        "runnerMinutes": round(wall / 60000, 6),
                        "peakRSSKiB": int((Path(tmp) / "rss").read_text().splitlines()[-1]),
                    }
                    try:
                        obs = json.loads(proc.stdout[proc.stdout.rindex(b'{"observed":') :])
                    except (ValueError, KeyError):
                        obs = {
                            "fault": "timeout" if proc.returncode == 124 else "infrastructure",
                            "detail": (proc.stderr or proc.stdout)[-1200:].decode(errors="replace"),
                        }
                    expected = diagnosis if cell in ("affected", "port") else None
                    data.update(
                        obs,
                        matched=obs["fault"] == expected and proc.returncode == int(bool(expected)),
                        firstFailureNodeMs=obs.get("elapsedMs") if obs["fault"] else None,
                    )
                    runs.append(data)
                    save(output, result)
                    print(case, cell, repeat, obs["fault"], wall, flush=True)
            if pair[0] == "port":

                def ids(folder, file):
                    return json.loads(sp.check_output(["node", root / "inventory.mjs", file], cwd=folder))

                before = Counter(ids(dirs["clean"], name))
                for cell in pair:
                    tui = dirs[cell]
                    d = tui.parent
                    sp.run(
                        ["git", "apply", "--unidiff-zero", root / f"{case}.discovery.patch"],
                        cwd=d,
                        check=True,
                    )
                    after = Counter(ids(tui, name))
                    assert not after - before and before - after
                    removed = list((before - after).elements())
                    if cell == "port":
                        exclusion = {
                            "file": files[-1],
                            "removed": removed,
                            "remaining": after.total(),
                            "discoverySHA256": digest(d / files[-1]),
                        }
                    else:
                        assert exclusion["removed"] == removed and exclusion["discoverySHA256"] == digest(
                            d / files[-1]
                        )
                cells["discovery"] = exclusion
                save(output, result)
assert len(runs) == 16 and all(r["matched"] for r in runs), output
for case in result["cells"]:
    for pair in [("affected", "port"), ("fixed", "clean")]:
        assert (
            len(
                {
                    json.dumps(r["observed"], sort_keys=True)
                    for r in runs
                    if r["case"] == case and r["cell"] in pair
                }
            )
            == 1
        )
print(output)
