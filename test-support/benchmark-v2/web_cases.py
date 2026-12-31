"""Replay the registered Web client witnesses for one public track."""

import csv
import hashlib
import json
import os
import random
import shutil
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path

reg = Path(__file__).resolve().parent
repo = reg.parents[1]
track, dest = sys.argv[1:]
if not __debug__ or track not in ("main", "branch"):
    raise SystemExit("Run with assertions enabled and select main or branch")
here = reg / f"web-{track}"
out = Path(dest).resolve()
out.mkdir()
base = "4a11843daacd3a978b2859892a25a632e4cb110a"
pnpm = ["corepack", "pnpm@11.13.1"]
packages = ["web-console", "protocol/app-server", "tui"]
os.environ.update(
    pnpm_config_verify_deps_before_run="false",
    TMPDIR=str(out),
    COREPACK_ENABLE_NETWORK="0",
    NO_COLOR="1",
    RUSTX_FC_SEED="757",
    RUSTX_FC_SCALE="1",
    GIT_CEILING_DIRECTORIES=str(out),
)
rng = random.Random(757)


def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def elapsed(t):
    return round(time.monotonic() - t, 4)


cases = {
    "reset": (
        "app/settings/WorkspaceFollowGlobal.tsx",
        "restores the workspace editor after abandoning an uncertain reset",
        ("workspace editor missing after review: expected false to be true",),
    ),
    "projection": (
        "client/trace-reads.ts",
        "publishes authoritative records for an empty live trace",
        ("authoritative records missing: expected [] to deeply equal [ 'trace:1', 'trace:2' ]",),
    ),
    "scope": (
        "app/workflows/machines/library.ts",
        "scope keeps workspace files after the user list returns late",
        ("late user listing accepted", "user.yaml"),
    ),
    "gesture": (
        "presentation/catalog/CardMenu.tsx",
        "gesture selects the catalog active at press across a refresh",
        ("wrong catalog selected", "opened:move"),
    ),
    "deletion": (
        "app/resources/shared/McpPermissionDetail.tsx",
        "deletion cannot submit a null MCP definition from Permissions",
        ("permission form submitted server deletion", '"authored": null'),
    ),
}
inputs = [
    Path(__file__),
    reg / "public.tsv",
    *sorted(here.glob("*.ts*")),
    *sorted(here.glob("*.patch")),
]
meta = {
    "kind": "external qualification only",
    "node": sp.check_output(["node", "-v"], text=True).strip(),
    "pnpm": sp.check_output(pnpm + ["-v"], cwd=out, text=True).strip(),
    "seed": 757,
    "scale": 1,
    "timeout_s": 1200,
    "sha256": {p.name: sha(p) for p in inputs},
    "cells": {},
}
assert meta["node"].startswith("v24.") and meta["pnpm"] == "11.13.1"
assert f"{sha(inputs[1])}  public.tsv" in (reg / "SHA256SUMS").read_text()


def prepare(d, case, arm, rev):
    start = time.monotonic()
    with (out / "setup.log").open("ab") as log:

        def run(cmd):
            sp.run(cmd, cwd=d, stdout=log, stderr=sp.STDOUT, check=True)

        with sp.Popen(["git", "-C", repo, "archive", rev, *packages], stdout=sp.PIPE) as archive:
            sp.run(["tar", "-x"], cwd=d, stdin=archive.stdout, check=True)
            assert archive.wait() == 0
        locks = {p: sha(d / p / "pnpm-lock.yaml") for p in packages}
        for p in packages:
            run(pnpm + ["--dir", p, "install", "--prefer-offline", "--frozen-lockfile", "--ignore-scripts"])
            assert sha(d / p / "pnpm-lock.yaml") == locks[p]
        run(pnpm + ["--dir", "web-console", "run", "build:host"])
        if arm == "fault":
            run(["git", "apply", "--unidiff-zero", here / f"{case}-fault.patch"])
        if rev == base:
            run(["git", "apply", "--unidiff-zero", "--check", here / f"{case}-discovery.patch"])
        web = d / "web-console"
        env = {}
        src = "src/" + cases[case][0]
        if case == "reset":
            env = {
                "WITNESS_PAGE": "Advanced" if rev == base else "Tools & Permissions",
                "WITNESS_REVIEW": "Keep customization" if arm == "affected" else "Review workspace settings",
            }
        (external,) = here.glob(case + ".ts*")
        test = f"test/witness.test{external.suffix}"
        shutil.copyfile(external, web / test)
        assert sha(web / test) == meta["sha256"][external.name]
        return {
            "revision": rev,
            "env": env,
            "locks": locks,
            "source": src,
            "source_sha256": sha(web / src),
            "test": test,
            "test_sha256": sha(web / test),
            "setup_s": elapsed(start),
        }


def witness(d, key, rep, cell):
    log = out / f"{key}-{rep}.log"
    report = d / "web-console/report.json"
    report.unlink(missing_ok=True)
    cmd = pnpm + [
        "--dir",
        "web-console",
        "exec",
        "vitest",
        "run",
        cell["test"],
        "--no-cache",
        "--reporter=verbose",
        "--reporter=json",
        "--outputFile.json=report.json",
    ]
    start = time.monotonic()
    first = None
    with (
        log.open("w") as f,
        sp.Popen(
            ["/usr/bin/time", "-f", "%M", "-o", "rss", "timeout", "-k", "5", "1200", *cmd],
            cwd=d,
            env=os.environ | cell["env"],
            stdout=sp.PIPE,
            stderr=sp.STDOUT,
            text=True,
        ) as proc,
    ):
        for line in proc.stdout:
            f.write(line)
            if first is None and any(x in line for x in ("×", "FAIL", "AssertionError")):
                first = elapsed(start)
    wall = elapsed(start)
    assert all(sha(d / p / "pnpm-lock.yaml") == h for p, h in cell["locks"].items())
    row = {
        "cell": key,
        "rep": rep,
        "exit": proc.returncode,
        "wall_s": wall,
        "runner_min": round(wall / 60, 6),
        "first_failure_s": first,
        "peak_rss_kib": int((d / "rss").read_text().splitlines()[-1]),
        "log_sha256": sha(log),
        "status": "timeout" if proc.returncode in (124, 137) else "infrastructure",
    }
    if report.exists():
        data = json.loads(report.read_text())
        tests = [a for suite in data["testResults"] for a in suite["assertionResults"]]
        row["tests"] = {a["title"]: a["status"] for a in tests}
        failed = [a for a in tests if a["status"] == "failed"]
        msg = "\n".join(m for a in failed for m in a["failureMessages"])
        if failed and key.startswith("deletion-"):
            msg += log.read_text().partition("- Expected")[2].partition(" ❯")[0]
        row["diagnostic"] = msg.replace(str(d), "")[:650]
        _, target, parts = cases[key.partition("-")[0]]
        valid = len(tests) == 1 and target in row["tests"] and tests[0]["status"] in ("passed", "failed")
        signature = all(part in row["diagnostic"] for part in parts)
        if valid and not failed and proc.returncode == 0:
            row["status"] = "pass"
        elif valid and proc.returncode == 1 and [a["title"] for a in failed] == [target] and signature:
            row["status"] = "matched_failure"
    with (out / "runs.jsonl").open("a") as f:
        print(json.dumps(row, ensure_ascii=False), file=f)
    print(key, rep, row["status"], wall, flush=True)
    return row["status"] == ("matched_failure" if key.endswith(("affected", "fault")) else "pass")


ok = []
for item in csv.DictReader((reg / "public.tsv").read_text().splitlines(), delimiter="\t"):
    case = item["case"]
    if case not in cases or item["track"] != ("1" if track == "main" else "2"):
        continue
    for arms in [["affected", "fixed"], ["fault", "clean"]]:
        if arms[0] == "fault":
            rng.shuffle(arms)
        for arm in arms:
            rev = base if arm in ("fault", "clean") else item["reference" if arm == "fixed" else "affected"]
            key = f"{case}-{arm}"
            with tempfile.TemporaryDirectory(dir=out) as tmp:
                d = Path(tmp)
                cell = meta["cells"][key] = prepare(d, case, arm, rev)
                (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
                for rep in (1, 2):
                    ok.append(witness(d, key, rep, cell))
    a, b = [meta["cells"][case + "-" + arm] for arm in ("fault", "clean")]
    assert (
        a["locks"] == b["locks"]
        and a["test_sha256"] == b["test_sha256"]
        and a["source_sha256"] != b["source_sha256"]
    )
assert meta["sha256"] == {p.name: sha(p) for p in inputs}
sys.exit(0 if len(ok) == (16 if track == "main" else 24) and all(ok) else 1)
