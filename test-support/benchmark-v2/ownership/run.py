import csv
import fcntl
import hashlib
import json
import os
import random
import re
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
PORT = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"
CASES = {
    r["case"]: r
    for r in csv.DictReader((HERE.parent / "public.tsv").open(), delimiter="\t")
    if r["source"] == "609" and r["track"] == "2"
}
ROOT = Path("src/runtime/conversation_runtime")
TESTS = ROOT / "issue606_tests.rs"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def save(record):
    with (WORK / "runs.jsonl").open("a") as out:
        print(json.dumps(record), file=out)
    print(record["case"], record["cell"], record["stage"], record["status"], flush=True)


def command(src, meta, stage, args):
    metrics = src.parent / "metrics"
    start = time.monotonic()
    proc = sp.run(
        ["/usr/bin/time", "-f", "%M", "-o", metrics, "timeout", "1200", *args],
        cwd=src,
        stdout=sp.PIPE,
        stderr=sp.STDOUT,
        text=True,
        check=False,
    )
    wall = round(time.monotonic() - start, 4)
    log = proc.stdout
    (src.parent / f"{stage}.log").write_text(log)
    record = dict(
        meta,
        stage=stage,
        command=args,
        status=proc.returncode,
        wall_s=wall,
        peak_kib=int(metrics.read_text().splitlines()[-1]),
    )
    if stage == "build":
        if proc.returncode:
            first = log.find("error")
            record["diagnostic"] = log[first : first + 2400] if first >= 0 else log[-800:]
        save(record)
        return re.search(r"Executable unittests src/lib.rs \((.+)\)", log)[1] if not proc.returncode else None
    lines = [line for line in log.splitlines() if line.startswith("OWNERSHIP ")]
    record.update(observations=lines, log=log.strip(), first_failure_exit_s=wall if proc.returncode else None)
    expected = HERE / (meta["case"] + ".json")
    bad = meta["cell"] in ("affected", "fault")
    signature = json.loads(expected.read_text())["bad" if bad else "good"]
    verdict = "FAILED" if bad else "ok"
    record["match"] = (
        lines == signature
        and proc.returncode == (101 if bad else 0)
        and "running 1 test" in log
        and f"test {args[2]} ... {verdict}" in log
    )
    save(record)
    return record["match"]


def lean(src):
    # Keep cfg(test) fixture APIs, skip code generation for unrelated test bodies.
    for tree in ["src", "tests"]:
        for path in (src / tree).rglob("*.rs"):
            code = path.read_text()
            reduced = re.sub(r"(?m)^(\s*)#\[(?:tokio::)?test(?:\([^\]]*\))?\]", r"\1#[cfg(any())]", code)
            if reduced != code:
                path.write_text(reduced)
    lib = src / "src/lib.rs"
    lib.write_text("#![allow(unused)]\n" + lib.read_text())


def prepare(src, case, port, cell):
    if case != "lock" or cell != "affected":
        lean(src)
    witness = (HERE / f"{case}.rs").read_text()
    if case == "lock" and not port:
        witness = witness.replace(")).await.", ")).")
    if case != "lock":
        from schedule import instrument

        witness = instrument(src, case, port, witness)
    with (src / TESTS).open("a") as out:
        out.write("\n" + witness)
    (src / "src/lib.rs").touch()
    return digest(witness.encode())


def replay(case, cell):
    start = time.monotonic()
    port = cell in ("fault", "clean")
    sha = PORT if port else CASES[case][cell]
    base = Path(tempfile.mkdtemp(prefix=f"{case}-{cell}-", dir=WORK))
    src = base / "src"
    src.mkdir()
    with sp.Popen(["git", "archive", sha], stdout=sp.PIPE) as archive:
        sp.run(["tar", "-x", "-C", src], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    patch = b""
    if cell == "fault":
        patch = (HERE / f"{case}.patch").read_bytes()
        sp.run(["git", "apply", "-"], cwd=src, input=patch, check=True)
    witness = prepare(src, case, port, cell)
    meta = {
        "case": case,
        "cell": cell,
        "revision": sha,
        "attempt": base.name,
        "lock": digest((src / "Cargo.lock").read_bytes()),
        "witness": witness,
        "patch": digest(patch) if patch else None,
        "setup_s": round(time.monotonic() - start, 4),
    }
    exe = command(src, meta, "build", ["cargo", "test", "--locked", "-p", "rustx", "--lib", "--no-run"])
    if not exe:
        return False
    selector = f"runtime::conversation_runtime::issue606_tests::external_{case}"
    trials = [command(src, meta, str(trial), [exe, "--exact", selector, "--nocapture"]) for trial in (1, 2)]
    return all(trials)


if __name__ == "__main__":
    WORK = Path(sys.argv[1]).resolve()
    WORK.mkdir(parents=True, exist_ok=True)
    lock = (WORK / "qualification.lock").open("a")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    os.environ.update(
        CARGO_TARGET_DIR=str(WORK / "target"),
        CARGO_BUILD_JOBS="3",
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_INCREMENTAL="0",
    )
    rng = random.Random(757)
    results = []
    for case in CASES:
        for pair in [["affected", "reference"], ["fault", "clean"]]:
            rng.shuffle(pair)
            for cell in pair:
                if len(sys.argv) == 2 or (
                    case == sys.argv[2] and (len(sys.argv) == 3 or cell in sys.argv[3:])
                ):
                    results.append(replay(case, cell))
    sys.exit(0 if results and all(results) else 1)
