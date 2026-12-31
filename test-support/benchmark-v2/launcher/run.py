"""Run from repo root with a fresh setup.sh tree. Only disposable inputs are edited."""

import csv
import hashlib
import json
import os
import random
import re
import subprocess as sp
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = Path(sys.argv[1]).resolve()
OUT = ROOT.parent / sys.argv[2]
retry = sys.argv[3:] == ["--retry-startup"]
if retry:
    failed_starts = {
        row["key"]
        for row in map(json.loads, (OUT / "runs.jsonl").read_text().splitlines())
        if row["status"] == "infrastructure"
        and "awk: cannot open" in (OUT / (row["key"] + ".log")).read_text()
    }
    OUT = OUT / "retry"
OUT.mkdir(exist_ok=sys.argv[2] == "report")
os.environ.update(
    TMPDIR=str(ROOT),
    PATH=f"{ROOT}/bin:{os.environ['PATH']}",
    UV_OFFLINE="1",
    COREPACK_ENABLE_NETWORK="0",
    pnpm_config_verify_deps_before_run="false",
    RUSTX_FC_SEED="757",
    RUSTX_FC_SCALE="2",
    NO_COLOR="1",
)
HEAD = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"
BASE = "6f193671deea43714baa1dfd18e7db1ef6e2543a"
manifest = HERE.parent / "public.tsv"
case = next(
    r
    for r in csv.DictReader(manifest.open(), delimiter="\t")
    if r["case"] == "launcher"
)
source = "dev/src/launcher.ts"
test = "dev/test/launcher.test.ts"
web = ROOT / "web-console"
changed = [
    "web-console/test/" + name
    for name in [
        "projection-delta.test.ts",
        "settings.test.tsx",
        "file-observation-feed.test.ts",
        "e2e/client-properties.spec.ts",
    ]
]
withheld = [
    "web-console/test/e2e/" + name + ".spec.ts"
    for name in ["dev-launcher", "plaintext-lan"]
]


def git(*args):
    return sp.check_output(["git", *args])


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def elapsed(start):
    return round(time.monotonic() - start, 3)


def prepare(side, mode, arm):
    start = time.monotonic()
    for name in [source, test, *changed, *withheld]:
        path = ROOT / name
        if (
            (mode == "discovery" and name in withheld)
            or (name in changed[2:] and arm == "base")
            or (arm == "omit" and name == changed[3])
        ):
            path.unlink(missing_ok=True)
            continue
        rev = BASE if arm != "combined" and name in changed[:2] else HEAD
        data = git("show", f"{rev}:{name}")
        if arm == "omit" and name == changed[2]:
            data = (
                data[: data.index(b"it('delivers ordered")]
                + data[data.index(b"it('preserves the last") :]
            )
        path.write_bytes(data)
    for patch in [side == "fault" and "port", mode == "discovery" and "discovery"]:
        if patch:
            sp.run(["git", "apply", HERE / (patch + ".patch")], cwd=ROOT, check=True)
    return elapsed(start)


def run(key, cwd, cmd, limit, setup, pattern):
    start = time.monotonic()
    first = None
    log = OUT / (key + ".log")
    rss = OUT / "rss"
    with (
        log.open("w") as f,
        sp.Popen(
            [
                "/usr/bin/time",
                "-f",
                "%M",
                "-o",
                rss,
                "timeout",
                "-k",
                "5",
                str(limit),
                *cmd,
            ],
            cwd=cwd,
            stdout=sp.PIPE,
            stderr=sp.STDOUT,
            text=True,
        ) as proc,
    ):
        for line in proc.stdout:
            f.write(line)
            if first is None and re.search(pattern, line):
                first = elapsed(start)
    wall = elapsed(start)
    return {
        "key": key,
        "setup_s": setup,
        "wall_s": wall,
        "runner_min": round(wall / 60, 5),
        "first_failure_s": first,
        "rss_kib": int(rss.read_text().splitlines()[-1]),
        "exit": proc.returncode,
        "log_sha256": sha(log),
        "status": "timeout" if proc.returncode in (124, 137) else "infrastructure",
    }, log.read_text()


def save(row):
    print(row["key"], row["status"], row["wall_s"], flush=True)
    with (OUT / "runs.jsonl").open("a") as f:
        print(json.dumps(row), file=f)


def qualify():
    rng = random.Random(757)
    for pair in [["affected", "reference"], ["clean", "fault"]]:
        for rep in (1, 2):
            order = pair.copy()
            rng.shuffle(order)
            for side in order:
                start = time.monotonic()
                history = side in case
                d = OUT / side if history else ROOT
                if history:
                    d.mkdir(exist_ok=True)
                    sp.run(
                        ["tar", "-xC", d],
                        input=git(
                            "archive",
                            case[side],
                            "dev/src",
                            "tui/src/configuration-command.ts",
                        ),
                        check=True,
                    )
                else:
                    prepare(side, "retention", "combined")
                cmd = ["node", HERE / "witness.mjs", "history" if history else "port"]
                row, log = run(
                    f"{side}-{rep}",
                    d,
                    cmd,
                    1200,
                    elapsed(start),
                    "workspace omitted|Error:",
                )
                row.update(
                    revision=case[side] if history else HEAD,
                    source_sha256=sha(d / source),
                )
                if row["exit"] == 10 and "workspace omitted" in log.splitlines():
                    row["status"] = "matched_failure"
                if (
                    row["exit"] == 0
                    and "canonical workspace admitted" in log.splitlines()
                ):
                    row["status"] = "pass"
                save(row)
                assert row["status"] == (
                    "matched_failure" if side in ("affected", "fault") else "pass"
                )


def dev(row, log):
    results = re.findall(
        r"^([✔✖﹣]) (.*?) \([\d.]+ms\)", log.partition("ℹ tests ")[0], re.MULTILINE
    )
    ids = sorted(name for _, name in results)
    failed = [name for mark, name in results if mark == "✖"]
    row.update(
        ids=ids, failed=failed, ignored=[name for mark, name in results if mark == "﹣"]
    )
    if len(set(ids)) != len(ids) or f"ℹ tests {len(ids)}\n" not in log or not ids:
        return
    if "test timed out after" in log:
        row["status"] = "test_timeout"
    if not row["exit"] and not failed:
        row["status"] = "pass"
    if (
        row["exit"] == 1
        and failed
        == [
            "Web creates one token/config, passes the bound endpoint, and cleanup waits for BOTH owned children"
        ]
        and "-   initialWorkspaces:" in log
    ):
        row["status"] = "matched_failure"
        row["signature"] = "missing initialWorkspaces in host config"


def cells():
    rng = random.Random(757)
    for mode in ["retention", "discovery"]:
        for rep in (1, 2):
            for side in ["clean", "fault"]:
                arms = ["base", "combined", "omit"]
                rng.shuffle(arms)
                for arm in arms:
                    yield f"{mode}-{rep}-{side}-{arm}", prepare(side, mode, arm)


def vitest(key, setup):
    report = OUT / (key + ".json")
    cmd = [
        "pnpm",
        "exec",
        "vitest",
        "run",
        "--no-cache",
        "--reporter=default",
        "--reporter=json",
        f"--outputFile.json={report}",
    ]
    row, log = run(key, web, cmd, 1800, setup, r"× |❯ test/| FAIL ")
    row.update(ids=[], ignored=[], failed=[], collection_errors=[])
    if report.exists():
        data = json.loads(report.read_text())
        for suite in data["testResults"]:
            file = Path(suite["name"]).relative_to(web).as_posix()
            if suite["status"] == "failed" and not suite["assertionResults"]:
                row["collection_errors"].append(file)
            for a in suite["assertionResults"]:
                name = file + " > " + a["fullName"]
                row["ids"].append(name)
                if a["status"] == "failed":
                    row["failed"].append(name)
                elif a["status"] != "passed":
                    row["ignored"].append(name)
        row["ids"].sort()
        if (
            row["ids"]
            and not row["collection_errors"]
            and len(row["ids"]) == data["numTotalTests"]
        ):
            if not row["exit"] and data["success"] and not row["failed"]:
                row["status"] = "pass"
            elif row["exit"] == 1 and row["failed"]:
                row["status"] = "unmatched_failure"
        row["diagnostics"] = [
            s[:200]
            for s in log.splitlines()
            if s.startswith(("Error:", "AssertionError:", "Counterexample:"))
        ]
    save(row)


def shard(key, setup, index):
    mode, _, _, arm = key.split("-")
    inventory = json.loads((ROOT.parent / "browser" / f"{mode}-{arm}.json").read_text())
    files = inventory["shards"][index - 1]
    expected = sorted(t["id"] for t in inventory["tests"] if t["file"] in files)
    assert expected and len(set(expected)) == len(expected)
    selection = OUT / f"{key}.txt"
    selection.write_text("\n".join(files) + "\n")
    report = OUT / f"{key}.json"
    os.environ.update(
        RUSTX_E2E_PREVIEW_PORT=str(15300 + index * 2),
        RUSTX_E2E_FIXTURE_PORT=str(15301 + index * 2),
        PLAYWRIGHT_JSON_OUTPUT_FILE=str(report),
    )
    cmd = ["bash", HERE / "shard.sh", ROOT, selection]
    row, _log = run(key, web, cmd, 3600, setup, r"✘|Error:|TimeoutError:")
    row.update(missing=expected, ignored=[], failed=[], diagnostics={})
    seen = []

    def visit(suites):
        for suite in suites:
            for spec in suite["specs"]:
                for test_result in spec["tests"]:
                    name = spec["id"] + "@" + test_result["projectName"]
                    for result in test_result["results"]:
                        seen.append(name)
                        if result["status"] == "skipped":
                            row["ignored"].append(name)
                        elif result["status"] != "passed":
                            row["failed"].append(name)
                            msg = result.get("error", {}).get(
                                "message", result["status"]
                            )
                            row["diagnostics"][name] = re.sub(
                                r"\x1b\[[0-9;]*m", "", msg
                            )[:300]
            visit(suite.get("suites", []))

    if report.exists():
        data = json.loads(report.read_text())
        visit(data["suites"])
        row["missing"] = sorted(set(expected) - set(seen))
        if sorted(seen) == expected and not data["errors"]:
            if not row["exit"] and not row["failed"]:
                row["status"] = "pass"
            elif row["exit"] == 1 and row["failed"]:
                row["status"] = "failures_for_review"
    save(row)


assert git("rev-parse", HEAD + ":dev") == git("rev-parse", BASE + ":dev")
assert set(
    git("diff", "--name-only", BASE, HEAD, "--", "web-console/test")
    .decode()
    .splitlines()
) == set(changed)
assert f"{sha(manifest)}  public.tsv" in (HERE.parent / "SHA256SUMS").read_text()
if sys.argv[2] == "dev":
    qualify()
    for key, setup in cells():
        row, log = run(key, ROOT / "dev", ["pnpm", "test"], 1800, setup, r"✖|Error \[")
        dev(row, log)
        save(row)
elif sys.argv[2] == "report":
    from report import summarize

    summarize(ROOT.parent, HERE, dev, case, HEAD, BASE)
elif sys.argv[2] == "web":
    for key, setup in cells():
        vitest(key, setup)
elif sys.argv[2] == "browser":
    for mode in ["retention", "discovery"]:
        for arm in ["base", "combined", "omit"]:
            prepare("clean", mode, arm)
            data = sp.check_output(
                ["node", HERE / "browser.mjs", HEAD], cwd=web, timeout=3600
            )
            (OUT / f"{mode}-{arm}.json").write_bytes(data)
elif sys.argv[2] in {f"shard{i}" for i in range(1, 7)}:
    for key, setup in cells():
        if not retry or key in failed_starts:
            shard(key, setup, int(sys.argv[2][-1]))
else:
    raise ValueError("expected dev, web, browser or shard1..6")
sp.run(["sha256sum", "--check", "inputs.sha256"], cwd=ROOT, check=True)
