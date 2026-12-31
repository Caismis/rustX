"""python3 qualify.py /path/to/full/repo fresh-output-dir (Linux, offline Corepack and pnpm stores)"""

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

here = Path(__file__).resolve().parent
repo, out = (Path(x).resolve() for x in sys.argv[1:])
out.mkdir()
reg = repo / "test-support/benchmark-v2"
retry = repo / "test-support/study/client/retry.ts"
base = "f6cbade13360c4171ad4bde8fdf8f3e1f8c98f3c"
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


inputs = [
    Path(__file__),
    reg / "public.tsv",
    retry,
    reg / "feed-reference.patch",
    reg / "feed-witness.patch",
    here / "web-fault.patch",
    here / "web-discovery.patch",
    here / "feed-discovery.patch",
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
assert sha(retry) == "bcc4316bfcfe984e7a98389ff4c2d0bb79d732cffb969584e0274b5cd9bc21a7"
for p in inputs[1:2] + inputs[3:5]:
    assert f"{sha(p)}  {p.name}" in (reg / "SHA256SUMS").read_text()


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
            run(pnpm + ["--dir", p, "install", "--offline", "--frozen-lockfile", "--ignore-scripts"])
            assert sha(d / p / "pnpm-lock.yaml") == locks[p]
        run(pnpm + ["--dir", "web-console", "run", "build:host"])
        if rev == base:
            run(["git", "apply", "--unidiff-zero", "--check", here / f"{case}-discovery.patch"])
        web = d / "web-console"
        if case == "web":
            if arm == "fault":
                run(["git", "apply", here / "web-fault.patch"])
            src = "src/client/request-pipeline.ts"
            test = "test/witness.test.ts"
            shutil.copyfile(retry, web / test)
        else:
            src = "src/workspaces/file-observation.ts"
            test = "test/file-observation-feed.test.ts"
            run(["git", "apply", "--unidiff-zero", reg / "feed-witness.patch"])
            if arm in ("fixed", "clean"):
                run(["git", "apply", "--unidiff-zero", reg / "feed-reference.patch"])
        return {
            "revision": rev,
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
            stdout=sp.PIPE,
            stderr=sp.STDOUT,
            text=True,
        ) as proc,
    ):
        for line in proc.stdout:
            f.write(line)
            if first is None and any(
                x in line for x in ("×", "FAIL", "AssertionError", "Client control capacity reached")
            ):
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
        web = key.startswith("web")
        if failed and not web:
            diff = log.read_text().partition("- Expected")[2].partition(" ❯")[0]
            msg = msg.splitlines()[0] + diff
        row["diagnostic"] = msg.replace(str(d), "")[:650]
        target = (
            "retry C reaches the wire with 2 outstanding releases"
            if web
            else "delivers a limit-sized frame regardless of the next frame sharing a read"
        )
        count = 2 if web else (3 if key.endswith(("affected", "fixed")) else 4)
        valid = (
            len(tests) == count
            and target in row["tests"]
            and all(a["status"] in ("passed", "failed") for a in tests)
        )
        signature = (
            "Client control capacity reached" in msg
            if web
            else all(x in msg for x in ("file-界", '+     "unknown"', '-     "ended"', '+   "changes": []'))
        )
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
    if case not in ("web", "feed"):
        continue
    for arms in [["affected", "fixed"], ["fault", "clean"]]:
        if arms[0] == "fault":
            rng.shuffle(arms)
        for arm in arms:
            rev = (
                base
                if arm in ("fault", "clean")
                else item["reference"]
                if arm == "fixed" and case == "web"
                else item["affected"]
            )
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
sys.exit(0 if len(ok) == 16 and all(ok) else 1)
