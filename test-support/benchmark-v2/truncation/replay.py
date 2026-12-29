"""Replay the pre-redesign UTF-8 cutoff. No compatible current fault port exists."""

import csv
import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from ownership.run import lean

CASE = next(
    c
    for c in csv.DictReader((HERE.parent / "public.tsv").open(), delimiter="\t")
    if c["case"] == "truncation"
)
SOURCE = "src/runtime/permission/review.rs"
TEST = "runtime::permission::review::review_multibyte_boundary"


def digest(content):
    return hashlib.sha256(content).hexdigest()


def check(rows):
    for (side, step), row in zip(
        ((side, step) for side in ("affected", "reference") for step in range(3)), rows, strict=True
    ):
        assert (side, step, CASE[side]) == (row["side"], row["step"], row["revision"])
        assert row["witness"] == digest((HERE / "witness.rs").read_bytes())
        for path in ("Cargo.lock", SOURCE):
            assert digest(subprocess.check_output(["git", "show", f"{CASE[side]}:{path}"])) == row[path]
        if not step:
            assert row["exit"] == 0
            continue
        log = row["log"]
        assert digest(log.encode()) == row["output"]
        assert row["command"][-4:] == ["--", "--exact", TEST, "--nocapture"]
        assert "running 1 test" in log and "PROMPT complete at 8188" in log
        if side == "affected":
            assert row["exit"] == 101 and f"test {TEST} ... FAILED" in log
            assert "byte index 8192" in log and "界" in log and "PROMPT complete at 8191" not in log
        else:
            assert row["exit"] == 0 and f"test {TEST} ... ok" in log and "PROMPT complete at 8191" in log
    print("Truncation reproduced on history only. No owner or port score.")


def replay(out):
    out.mkdir()
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(out / "target"),
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_INCREMENTAL="0",
        CARGO_BUILD_JOBS="4",
        RUSTUP_TOOLCHAIN="1.100.0",
    )
    for side in ["affected", "reference"]:
        src = out / side
        src.mkdir()
        rev = CASE[side]
        with subprocess.Popen(["git", "archive", rev], stdout=subprocess.PIPE) as archive:
            subprocess.run(["tar", "-xm", "-C", src], stdin=archive.stdout, check=True)
            assert archive.wait() == 0
        meta = {path: digest((src / path).read_bytes()) for path in ("Cargo.lock", SOURCE)}
        lean(src)
        witness = (HERE / "witness.rs").read_bytes()
        with (src / SOURCE).open("ab") as f:
            f.write(b"\n" + witness)
        for step in range(3):
            command = [
                "cargo",
                "test",
                "--locked",
                "-p",
                "rustx",
                "--lib",
                *(["--", "--exact", TEST, "--nocapture"] if step else ["--no-run"]),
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


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Enable assertions for replay")
    folder = HERE
    if len(sys.argv) > 1:
        folder = Path(sys.argv[1]).resolve()
        replay(folder)
    check([json.loads(line) for line in (folder / "runs.jsonl").read_text().splitlines()])
