"""Replay the three public provider witnesses in disposable trees."""

import csv
import hashlib
import json
import os
import platform
import random
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PORT = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"
ENV = dict(
    os.environ,
    RUSTUP_TOOLCHAIN="1.100.0",
    CARGO_BUILD_JOBS="3",
    CARGO_PROFILE_TEST_DEBUG="0",
    CARGO_INCREMENTAL="0",
)
CONTROL = "invalid_request_error=ContextWindowExceeded,compactions=1,requests=2,completed=true"
EXPECTED = {
    "empty-calls": [
        "OBS ToolCalls=accepted(0) Stop=accepted(0)",
        "OBS ToolCalls=rejected(model stream terminated with ToolCalls but produced no complete canonical tool call) Stop=accepted(0)",
    ],
    "overflow": [
        f"OBS BadRequestError=ProviderError,compactions=0,requests=1,completed=false {CONTROL}",
        f"OBS BadRequestError=ContextWindowExceeded,compactions=1,requests=2,completed=true {CONTROL}",
    ],
    "heartbeat": ["OBS comment=0 ping=1 text=Hello world", "OBS comment=1 ping=1 text=Hello world"],
}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, env=ENV, text=True).strip()


def prepare(tree, case, rev, fault):
    paths = ["Cargo.toml", "Cargo.lock", "src", "tests", "examples", "crates", "pages", "protocol"]
    available = output("git", "ls-tree", "--name-only", rev).splitlines()
    inputs = [p for p in paths if p in available]
    if case == "overflow" and rev == PORT:
        inputs.append("web-console/test/fixtures/workflow-run-bounds.json")
    with subprocess.Popen(
        ["git", "archive", rev, "--", *inputs], cwd=ROOT, stdout=subprocess.PIPE
    ) as archive:
        subprocess.run(["tar", "-xm"], cwd=tree, stdin=archive.stdout, check=True)
        if archive.wait():
            raise RuntimeError("archive failed")
    if fault:
        subprocess.run(["git", "apply", HERE / f"{case}.patch"], cwd=tree, check=True)
    witness = (HERE / f"{case}.rs").read_text()
    build = ["cargo", "build", "--profile", "test", "--example", "provider_witness"]
    args = []
    package = "rustx"
    if case == "empty-calls" and rev == PORT:
        package = "rustx-types"
        examples = tree / "crates/rustx-types/examples"
        examples.mkdir(exist_ok=True)
        witness = (
            "pub use rustx_types::{message, model, runtime, tools};\n"
            '#[path = "../../../src/model/assembly.rs"] mod assembly;\n'
            + witness.replace("rustx::model::assembly", "assembly").replace("rustx::", "rustx_types::")
        )
        (examples / "provider_witness.rs").write_text(witness)
    elif case == "overflow":
        build = ["cargo", "test", "--no-run", "--lib"]
        if rev == PORT:
            target = tree / "tests/scripted/context/runtime_integration.rs"
            module = "context::runtime_integration"
        else:
            target = tree / "tests/scripted/m4_context_engine.rs"
            module = "m4_context_engine"
            witness = witness.replace(
                "                crate::scripted_suites::support::default_execution_policy(),\n", ""
            )
        with target.open("a") as source:
            source.write("\n" + witness)
        args = ["--exact", f"scripted_suites::{module}::provider_overflow_witness", "--nocapture"]
    else:
        if case == "empty-calls" and rev != PORT:
            module = tree / "src/agent/mod.rs"
            module.write_text(module.read_text().replace("\nmod assembly;", "\npub mod assembly;"))
            witness = witness.replace("rustx::model::assembly", "rustx::agent::assembly")
            if rev.startswith("a48b3beb7"):
                witness = witness.replace("stream.finish()", "stream.finish(&reason, None)")
        (tree / "examples/provider_witness.rs").write_text(witness)
    if package == "rustx" and "test-support = " in (tree / "Cargo.toml").read_text():
        build += ["--features", "test-support"]
    build += ["-p", package, "--locked", "--offline", "--message-format=json-render-diagnostics"]
    return build, args, hashlib.sha256(witness.encode()).hexdigest()


def measure(tree, command, log):
    stats = tree / "time.txt"
    start = time.monotonic()
    with log.open("w") as stream:
        result = subprocess.run(
            ["/usr/bin/time", "-q", "-f", "%M", "-o", stats, "timeout", "1200", *command],
            check=False,
            cwd=tree,
            env=ENV,
            stdout=stream,
            stderr=subprocess.STDOUT,
        )
    seconds = round(time.monotonic() - start, 6)
    return {
        "command": command,
        "exit": result.returncode,
        "seconds": seconds,
        "runner_minutes": seconds / 60,
        "peak_rss_kib": int(stats.read_text()),
    }


def replay(row, directory, orders):
    case = row["case"]
    for stage, revisions in [("history", [row["affected"], row["reference"]]), ("port", [PORT, PORT])]:
        cells = {}
        for arm, rev in enumerate(revisions):
            name = f"{case}-{stage}-{arm}"
            tree = directory / name
            tree.mkdir()
            start = time.monotonic()
            build, args, digest = prepare(tree, case, rev, stage == "port" and arm == 0)
            setup = {
                "case": case,
                "stage": stage,
                "arm": ["faulty", "clean"][arm],
                "revision": rev,
                "lock_sha256": sha(tree / "Cargo.lock"),
                "adapted_witness_sha256": digest,
                "preparation_seconds": round(time.monotonic() - start, 6),
            }
            log = directory / f"{name}.log"
            setup.update(measure(tree, build, log))
            print(json.dumps(setup), flush=True)
            if setup["exit"]:
                print(log.read_text()[-2000:], file=sys.stderr)
                continue
            artifacts = [
                json.loads(line)["executable"]
                for line in log.read_text().splitlines()
                if line.startswith("{") and json.loads(line).get("executable")
            ]
            (binary,) = artifacts
            shutil.copy2(binary, tree / "witness")
            cells[arm] = tree, ["./witness", *args]
        for rep, order in enumerate(orders[stage], 1):
            for arm in order:
                if arm not in cells:
                    continue
                tree, command = cells[arm]
                log = tree / f"run-{rep}.log"
                run = measure(tree, command, log)
                lines = log.read_text().splitlines()
                observed = [line for line in lines if line.startswith("OBS ")]
                match = run["exit"] == 0 and observed == [EXPECTED[case][arm]]
                run.update(
                    case=case,
                    stage=stage,
                    arm=["faulty", "clean"][arm],
                    repetition=rep,
                    observed=observed,
                    match=match,
                    first_failure_seconds=run["seconds"] if match and arm == 0 else None,
                )
                print(json.dumps(run), flush=True)
                if not match:
                    print(log.read_text()[-2000:], file=sys.stderr)
                yield match


def main():
    work = Path(sys.argv[1]).resolve()
    work.mkdir(parents=True)
    target = work / "target"
    ENV["CARGO_TARGET_DIR"] = str(target)
    directory = Path(tempfile.mkdtemp(dir=work))
    print(directory, file=sys.stderr, flush=True)
    print(
        json.dumps(
            {
                "port": PORT,
                "rustc": output("rustc", "-V"),
                "cargo": output("cargo", "-V"),
                "runner": platform.platform(),
                "target_present": target.exists(),
                "seed": 757,
                "sha256": {
                    p.name: sha(p) for p in sorted(HERE.iterdir()) if p.suffix in {".rs", ".py", ".patch"}
                },
                "manifest_sha256": sha(HERE.parent / "public.tsv"),
            }
        ),
        flush=True,
    )
    rng = random.Random(757)
    selected = set(sys.argv[2:] or EXPECTED)
    if not selected <= EXPECTED.keys():
        raise SystemExit("unknown case")
    results = []
    with (HERE.parent / "public.tsv").open() as manifest:
        for row in csv.DictReader(manifest, delimiter="\t"):
            if row["case"] not in EXPECTED:
                continue
            orders = {stage: [rng.sample([0, 1], 2) for _ in range(2)] for stage in ("history", "port")}
            if row["case"] in selected:
                results.extend(replay(row, directory, orders))
    if len(results) != len(selected) * 8 or not all(results):
        raise SystemExit("incomplete or unexpected observations")


if __name__ == "__main__":
    main()
