"""Repeat public witnesses with the binaries attested by the archived builds."""

import csv
import hashlib
import json
import os
import random
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
STUDY = HERE.parents[1] / "study"
CASES = {
    "mcp": ("history-010491e12^", "history-010491e12", "common-clean", "common-690"),
    "subagent": ("history-d78183e4a^", "history-5ccc1bf24", "common-clean", "common-158"),
    "execution": ("765c11f76-clean", "5f22d6118-clean", "c23cfb615-clean", "c23cfb615-fault"),
    "goal": ("h366-a775e7094^", "h366-a775e7094"),
    "trajectory": ("h671-9b451f772^", "h671-9b451f772"),
    "plugins": ("h672-49e3e481b^", "h671-9b451f772^"),
}


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def schedule():
    manifest = json.loads((STUDY / "durable/manifest.json").read_text())
    rng = random.Random(757)
    for row in csv.DictReader((HERE.parent / "public.tsv").open(), delimiter="\t"):
        case = row["case"]
        if case not in CASES:
            continue
        pr = row["source"]
        names = CASES[case]
        runtime = len(names) == 4
        if case == "execution":
            builds = json.loads((STUDY / "client/rust-setup.json").read_text())
        elif runtime:
            builds = json.loads((STUDY / f"runtime/{pr}.json").read_text())["builds"]
        else:
            names = (*names, "da5a43e83-0", "da5a43e83-" + pr)
        for side in ["affected", "reference", *rng.sample(["clean", "fault"], 2)]:
            name = names[["affected", "reference", "clean", "fault"].index(side)]
            if case == "execution":
                ref = builds[name]["rev"]
                expected = builds[name]["binary"]
                suite, exe, cwd, test = "client", name + ".bin", ".", "witness_718"
            elif runtime:
                ref = builds[name]["ref"]
                expected = builds[name]["binary"]
                suite = "runtime"
                exe = name
                cwd = name.removeprefix("history-") if name.startswith("history-") else "c23cfb615"
                test = "witness_" + pr
            else:
                key = name.split("-")[1] if name.startswith("h") else "da5a43e83"
                ref = manifest["sources"][key]["commit"]
                suite = "durable"
                exe = ("december/" if name.startswith(("h671", "h672")) else "") + name + ".bin"
                expected = manifest["binaries"][exe]
                cwd = name
                test = "witness" + pr
            assert ref == row.get(
                side,
                "c23cfb6153eb39eb8e20c12f56977f9170661dad"
                if runtime
                else "da5a43e83d7c779335bc91ecb47fc1db9eca2a0a",
            )
            for rep in (1, 2):
                yield {
                    "case": case,
                    "side": side,
                    "rep": rep,
                    "revision": ref,
                    "suite": suite,
                    "cwd": cwd,
                    "binary": expected,
                    "command": [exe, test, "--nocapture"],
                }


def replay(out, runtime, durable, client):
    out.mkdir()
    roots = {"runtime": runtime, "durable": durable, "client": client}
    checked = set()
    manifest = json.loads((STUDY / "durable/manifest.json").read_text())
    for name, expected in manifest["binaries"].items():
        if not name.endswith(".bin"):
            assert sha(durable / name) == expected
    for cell in schedule():
        root = roots[cell["suite"]]
        exe, *args = cell["command"]
        if exe not in checked:
            assert sha(root / exe) == cell["binary"], exe
            checked.add(exe)
        start = time.monotonic()
        result = subprocess.run(
            [
                "/usr/bin/time",
                "-q",
                "-o",
                out / "rss",
                "-f",
                "%M",
                "timeout",
                "-k",
                "5",
                "1200",
                root / exe,
                *args,
            ],
            cwd=root / cell["cwd"],
            env=dict(os.environ, PROPTEST_RNG_SEED="757", LC_ALL="C"),
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            check=False,
        )
        row = dict(
            cell,
            exit=result.returncode,
            seconds=round(time.monotonic() - start, 4),
            peak_kib=int((out / "rss").read_text()),
            log=result.stdout.decode(),
            log_sha256=hashlib.sha256(result.stdout).hexdigest(),
        )
        with (out / "runs.jsonl").open("a") as f:
            print(json.dumps(row), file=f)
        print(cell["case"], cell["side"], cell["rep"], row["exit"], flush=True)


def check(folder):
    rows = (json.loads(line) for line in (folder / "runs.jsonl").read_text().splitlines())
    for cell, row in zip(schedule(), rows, strict=True):
        assert cell.items() <= row.items()
        log = row["log"]
        assert hashlib.sha256(log.encode()).hexdigest() == row["log_sha256"]
        failed = cell["side"] in ("affected", "fault")
        assert row["exit"] == (101 if failed else 0)
        result = "FAILED" if failed else "ok"
        assert "running 1 test\n" in log and f"::{cell['command'][1]} ... {result}" in log
        match cell["case"]:
            case "mcp":
                assert (
                    "handshakes=2 blocked=false drain=[]"
                    if failed
                    else 'handshakes=1 blocked=true drain=["MCP physical settlement is unproven: audit-close"]'
                ) in log
            case "subagent":
                assert "parent=requested by the user child=[UserRequested]" in log
                cause = "UserRequested" if failed else "RuntimeShutdown"
                assert f"parent=the runtime is shutting down child=[{cause}]" in log
            case "trajectory":
                assert "reading immutable content" in log
                if failed:
                    assert "id: Some(Integer(46800))" in log and "data: Some(ReadCutExpired)" in log
            case "plugins":
                if failed:
                    assert "new session registration" in log and "left: [true, true]" in log
            case "execution":
                if failed:
                    assert "fresh read after expired page" in log and "execution context is closed" in log
            case "goal":
                assert "stale=true phase=Active charged=1" in log
                phase = "Active" if failed else "Paused"
                assert f"stale=false phase={phase} charged=1" in log
    print("48 witness observations verified. The registered stale Goal violation did not reproduce.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions for replay")
    if len(sys.argv) == 1:
        check(HERE)
    else:
        out, runtime, durable, client = (Path(arg).resolve() for arg in sys.argv[1:])
        replay(out, runtime, durable, client)
        check(out)
