"""Qualify the replacement race with a real Linux watcher outside the scored suites."""

import csv
import json
import os
import subprocess
import sys
import time
from hashlib import sha256
from pathlib import Path
from textwrap import indent

HERE = Path(__file__).resolve().parent
CONFIG = Path("crates/execution-client/src/watch/config.rs")
PORT = "5b913c467"
TEST = "watch::config::tests::witness_replaced_directory_delivers_child"
CALL = "        notify::Watcher::watch(self, path, mode)"
HOOK = """        if path.ends_with(".agents") && path.join("replacement").exists() {
            std::fs::rename(path.join("replacement"), path.join("skills")).unwrap();
            eprintln!("replacement before parent registration");
        }
"""


def git(*args):
    return subprocess.check_output(["git", *args], cwd=HERE)


def execute(work, records, key, command, env):
    start = time.monotonic()
    rss = work / "rss"
    result = subprocess.run(
        ["/usr/bin/time", "-q", "-o", rss, "-f", "%M", "timeout", "-k", "10", "1200", *command],
        cwd=work / "tree",
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=False,
    )
    (work / f"{key}.log").write_bytes(result.stdout)
    records[key] = {
        "command": command,
        "seconds": round(time.monotonic() - start, 3),
        "peakKiB": int(rss.read_text()),
        "exit": result.returncode,
        "logSha256": sha256(result.stdout).hexdigest(),
    }
    print(key, result.returncode, records[key]["seconds"], flush=True)
    return result.stdout.decode()


def main(work):
    if not __debug__ or any(work.iterdir()):
        raise SystemExit("Use an empty output directory with assertions enabled")
    with (HERE.parent / "public.tsv").open() as stream:
        (case,) = [row for row in csv.DictReader(stream, delimiter="\t") if row["case"] == "watch"]
    bad, fixed = case["affected"], case["reference"]
    port = git("rev-parse", PORT).decode().strip()
    witness = (HERE / "witness.rs").read_text()
    rows = {}
    data = {
        "case": "watch",
        "witnessSha256": sha256(witness.encode()).hexdigest(),
        "runnerSha256": sha256(Path(__file__).read_bytes()).hexdigest(),
        "runs": rows,
        "toolchain": subprocess.check_output(["rustc", "-Vv"], text=True),
    }
    tree = work / "tree"
    tree.mkdir()
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(work / "target"),
        CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_INCREMENTAL="0",
        PROPTEST_RNG_SEED="757",
    )
    cargo = [
        "cargo",
        "test",
        "--locked",
        "--all-features",
        "-p",
        "rustx-execution-client",
        "--bin",
        "rustx-execution-client",
    ]
    for name, revision, fault in [
        ("affected", bad, True),
        ("reference", fixed, False),
        ("clean", port, False),
        ("fault", port, True),
    ]:
        if name != "fault":
            if name != "affected":
                tree.rename(work / f"prior-{name}")
                tree.mkdir()
            with subprocess.Popen(
                ["git", "archive", revision], cwd=HERE.parents[2], stdout=subprocess.PIPE
            ) as archive:
                subprocess.run(["tar", "-xm", "-C", tree], stdin=archive.stdout, check=True)
                assert archive.wait() == 0
        current = git("show", f"{revision}:{CONFIG}").decode()
        marker = "\n#[cfg(test)]\nmod tests {"
        body, tests = current.split(marker)
        historical = git("show", f"{bad if fault else fixed}:{CONFIG}").decode().split(marker)[0]
        if name == "fault":
            body = historical
        assert body == historical and body.count(CALL) == 1
        source = (
            body.replace(CALL, HOOK + CALL)
            + marker
            + tests.rstrip().removesuffix("}")
            + indent(witness, "    ")
            + "}\n"
        )
        (tree / CONFIG).write_text(source)
        info = {
            "revision": revision,
            "bodySha256": sha256(body.encode()).hexdigest(),
            "instrumentedSha256": sha256(source.encode()).hexdigest(),
        }
        for rep in range(3):
            key = f"{name}-{rep or 'setup'}"
            command = [*cargo, "--no-run"] if not rep else [*cargo, "--", "--exact", TEST, "--nocapture"]
            log = execute(work, rows, key, command, env)
            row = rows[key]
            row.update(info)
            row["diagnostic"] = [
                line
                for line in log.splitlines()
                if "replacement before" in line
                or "missing notification" in line
                or line.startswith(("test result:", f"test {TEST} "))
            ]
            (work / "evidence.json").write_text(json.dumps(data, indent=2) + "\n")
            if not rep:
                assert row["exit"] == 0, log[-1000:]
                continue
            assert log.count("replacement before parent registration") == 1
            assert row["exit"] == (101 if fault else 0) and f"test {TEST} ... " in log
            expected = (
                "missing notification for .agents/skills/child" if fault else "test result: ok. 1 passed;"
            )
            assert expected in log, log[-1000:]


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
