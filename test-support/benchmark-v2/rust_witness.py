"""Run a Rust witness in the owner module on registered revisions."""

import csv
import hashlib
import json
import os
import random
import subprocess
import sys
import time
from pathlib import Path

from ownership.run import lean

HERE = Path(__file__).resolve().parent
PORT = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"


def digest(content):
    return hashlib.sha256(content).hexdigest()


def observe(case, side, log, status, test):
    faulty = side in ("affected", "fault")
    assert "running 1 test" in log
    assert status == (101 if faulty else 0)
    assert f"test {test} ... {'FAILED' if faulty else 'ok'}" in log
    if case == "truncation":
        assert "PROMPT complete at 8188" in log
        if faulty:
            assert "byte index 8192" in log and "界" in log and "PROMPT complete at 8191" not in log
        else:
            assert "PROMPT complete at 8191" in log
    elif case == "scan":
        assert "SCAN idle=primary" in log
        assert ("SCAN publication=backup" if faulty else "SCAN publication=primary") in log


def run(case, source, test):
    if not __debug__:
        raise SystemExit("Enable assertions for replay")
    folder = HERE / case
    witness = (folder / "witness.rs").read_bytes()
    row = next(c for c in csv.DictReader((HERE / "public.tsv").open(), delimiter="\t") if c["case"] == case)
    arms = {side: row[side] for side in ["affected", "reference"]}
    if case == "scan":
        arms.update(dict.fromkeys(random.Random(757).sample(["clean", "fault"], 2), PORT))
    if len(sys.argv) > 1:
        folder = Path(sys.argv[1]).resolve()
        replay(folder, arms, witness, source, test, case)
    rows = [json.loads(line) for line in (folder / "runs.jsonl").read_text().splitlines()]
    for (side, step), entry in zip(((side, step) for side in arms for step in range(3)), rows, strict=True):
        rev = arms[side]
        assert (side, step, rev) == (entry["side"], entry["step"], entry["revision"])
        assert entry["witness"] == digest(witness)
        assert entry.get("patch") == (
            digest((HERE / case / "fault.patch").read_bytes()) if side == "fault" else None
        )
        for path in ("Cargo.lock", source):
            assert digest(subprocess.check_output(["git", "show", f"{rev}:{path}"])) == entry[path]
        if not step:
            assert entry["exit"] == 0
            continue
        log = entry["log"]
        assert digest(log.encode()) == entry["output"]
        assert entry["command"][-4:] == ["--", "--exact", test, "--nocapture"]
        observe(case, side, log, entry["exit"], test)
    print(case, "verified", len(arms) * 2, "observations. No owner score inferred.")


def replay(out, arms, witness, source, test, case):
    out.mkdir()
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(out / "target"),
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_INCREMENTAL="0",
        CARGO_BUILD_JOBS="4",
        RUSTUP_TOOLCHAIN="1.100.0",
    )
    for side, rev in arms.items():
        src = out / side
        src.mkdir()
        with subprocess.Popen(["git", "archive", rev], stdout=subprocess.PIPE) as archive:
            subprocess.run(["tar", "-xm", "-C", src], stdin=archive.stdout, check=True)
            assert archive.wait() == 0
        meta = {path: digest((src / path).read_bytes()) for path in ("Cargo.lock", source)}
        if side == "fault":
            patch = HERE / case / "fault.patch"
            subprocess.run(["git", "apply", patch], cwd=src, check=True)
            meta["patch"] = digest(patch.read_bytes())
        lean(src)
        with (src / source).open("ab") as f:
            f.write(b"\n" + witness)
        for step in range(3):
            command = [
                "cargo",
                "test",
                "--locked",
                "-p",
                "rustx",
                "--lib",
                *(["--", "--exact", test, "--nocapture"] if step else ["--no-run"]),
            ]
            start = time.monotonic()
            result = subprocess.run(
                ["/usr/bin/time", "-q", "-o", out / "rss", "-f", "%M", "timeout", "1200", *command],
                env=env,
                cwd=src,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                check=False,
            )
            elapsed = time.monotonic() - start
            (out / f"{side}-{step}.log").write_bytes(result.stdout)
            row = {
                **meta,
                "side": side,
                "revision": rev,
                "step": step,
                "command": command,
                "witness": digest(witness),
                "exit": result.returncode,
                "seconds": round(elapsed, 3),
                "peak_kib": int((out / "rss").read_text()),
                "output": digest(result.stdout),
            }
            if step:
                row["log"] = result.stdout.decode()
            with (out / "runs.jsonl").open("a") as f:
                print(json.dumps(row), file=f)
            print(side, step, result.returncode, flush=True)
            if not step and result.returncode:
                raise SystemExit(result.returncode)
