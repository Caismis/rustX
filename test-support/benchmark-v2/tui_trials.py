"""Replay the two qualified terminal failures on every TUI owner test, outside CI."""

import gzip
import json
import os
import random
import shlex
import subprocess
import sys
from hashlib import sha256
from pathlib import Path
from time import monotonic

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = "a39376a044bb79e04c4301400dcabbe3261de1ce"
BASE = "6f193671deea43714baa1dfd18e7db1ef6e2543a"
PNPM = ["corepack", "pnpm@11.13.1"]


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def prepare(out, env, reporter):
    start = monotonic()
    tree = out / "owner"
    tree.mkdir()
    with subprocess.Popen(["git", "archive", TARGET], cwd=ROOT, stdout=subprocess.PIPE) as archive:
        subprocess.run(["tar", "-xm", "-C", tree], stdin=archive.stdout, check=True)
        if archive.wait():
            raise SystemExit("archive failed")
    subprocess.run([*PNPM, "install", "--frozen-lockfile"], cwd=tree / "tui", check=True)
    tree_provider = tree / "test-support/fake-provider"
    subprocess.run(["uv", "sync", "--frozen"], cwd=tree_provider, check=True)
    subprocess.run([*PNPM, "install", "--frozen-lockfile"], cwd=tree / "protocol/app-server", check=True)
    subprocess.run(["cargo", "build", "--workspace", "--bins", "--locked"], cwd=tree, env=env, check=True)
    package = tree / "tui/package.json"
    manifest = json.loads(package.read_text())
    script = manifest["scripts"]["test"]
    if not script.startswith("node --test "):
        raise ValueError(script)
    manifest["scripts"]["test"] = script.replace(
        "node --test ", f"node --test --test-timeout=30000 --test-reporter={shlex.quote(str(reporter))} ", 1
    )
    package.write_text(json.dumps(manifest))
    return tree, round(monotonic() - start, 3)


def select(tree, case, mode, arm, state):
    for rel in [
        "tui/test/deliveries.test.ts",
        "tui/test/number-wire.test.ts",
        "tui/test/status.test.ts",
        "tui/test/startup.test.ts",
        "tui/src/ui/app.ts",
        "tui/src/ui/components/status.ts",
    ]:
        ref = (
            BASE
            if arm == "baseline" and rel.endswith(("/deliveries.test.ts", "/number-wire.test.ts"))
            else TARGET
        )
        (tree / rel).write_bytes(subprocess.check_output(["git", "show", f"{ref}:{rel}"], cwd=ROOT))
    for do_apply, kind in [(mode == "discovery", "discovery"), (state == "fault", "port")]:
        if do_apply:
            subprocess.run(
                ["git", "apply", "--unidiff-zero", HERE / "tui" / f"{case}.{kind}.patch"],
                cwd=tree,
                check=True,
                env=dict(os.environ, GIT_CEILING_DIRECTORIES=str(tree.parent)),
            )
    return {
        str(path.relative_to(tree)): digest(path)
        for folder in ["src", "test"]
        for path in sorted((tree / "tui" / folder).rglob("*.ts"))
    }


def trial(out, tree, key, env):
    cmd = ["/usr/bin/time", "-q", "-f", "%M", "-o", out / "rss", "timeout", "-k", "10", "1500", *PNPM, "test"]
    start = monotonic()
    checks, first = [], None
    with (
        (out / f"{key}.log").open("w") as log,
        subprocess.Popen(
            cmd, env=env, cwd=tree / "tui", stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
        ) as proc,
    ):
        for line in proc.stdout:
            log.write(line)
            if line.startswith("OWNER "):
                row = json.loads(line[6:])
                if row[2] == "failed" and first is None:
                    first = round(monotonic() - start, 3)
                checks.append(row)
    seconds = round(monotonic() - start, 3)
    failed = [c for c in checks if c[2] == "failed"]
    print(key, proc.returncode, seconds, len(checks), len(failed), [c[:2] for c in failed[:3]], flush=True)
    return {
        "exit": proc.returncode,
        "peakKiB": int((out / "rss").read_text()),
        "seconds": seconds,
        "firstFailureSeconds": first,
        "runnerMinutes": round(seconds / 60, 6),
        "checks": checks,
    }


def main(out):
    out.mkdir()
    binary = out / "target/debug/rustx"
    reporter = HERE / "tui-reporter.mjs"
    env = dict(
        os.environ,
        RUSTX_FC_SEED="757",
        RUSTX_FC_SCALE="2",
        RUSTX_BINARY=str(binary),
        CARGO_PROFILE_DEV_DEBUG="0",
        CARGO_TARGET_DIR=str(out / "target"),
        RUSTX_REQUIRE_PROVIDER_EMULATOR="1",
    )
    tree, setup = prepare(out, env, reporter)
    results = {
        "revision": TARGET,
        "baseline": BASE,
        "setupSeconds": setup,
        "binary": digest(binary),
        "lock": digest(tree / "tui/pnpm-lock.yaml"),
        "protocol": digest(tree / "protocol/app-server/pnpm-lock.yaml"),
        "runner": digest(Path(__file__)),
        "reporter": digest(reporter),
        "sources": {},
        "runs": [],
    }
    rng = random.Random(757)
    for case in ["draft", "uncertain"]:
        for mode in ["retention", "discovery"]:
            for repeat in [1, 2]:
                for arm in rng.sample(["baseline", "combined"], 2):
                    for state in rng.sample(["clean", "fault"], 2):
                        key = f"{case}-{mode}-{repeat}-{arm}-{state}"
                        inputs = select(tree, case, mode, arm, state)
                        fingerprint = sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()
                        results["sources"][fingerprint] = inputs
                        run = trial(out, tree, key, env)
                        results["runs"].append(
                            dict(
                                case=case,
                                mode=mode,
                                repeat=repeat,
                                arm=arm,
                                state=state,
                                sources=fingerprint,
                                **run,
                            )
                        )
                        (out / "trials.json.gz").write_bytes(
                            gzip.compress(json.dumps(results).encode(), mtime=0)
                        )
                        if not run["checks"] or (state == "clean" and run["exit"] != 0):
                            raise SystemExit(f"Inspect incomplete or failed control {key}")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
