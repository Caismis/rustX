"""Run the persisted #646 boundary witness on the registered pair and its port."""

import csv
import json
import random
import subprocess as sp
import sys
from hashlib import sha256
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "test-support/study"))
from measure import digest, measure, save

PORT = "4866c45d9e26d769e00d88c6209aa8dd865e6d86"
SQLITE = "crates/rustx-durable/src/sqlite/"
TEST = SQLITE + "observation_checkpoint_tests.rs"
CASE = "checkpoint_reopens_with_a_renderable_body"


def run(out):
    out.mkdir()
    manifest = HERE.parent / "public.tsv"
    (case,) = (
        row
        for row in csv.DictReader(manifest.read_text().splitlines(), delimiter="\t")
        if row["case"] == "checkpoint"
    )
    source = sp.check_output(["git", "show", case["reference"] + ":" + TEST], cwd=ROOT)
    fixture = source[
        source.index(b"use rustx_types::message::content::TextBlock;") : source.index(
            b"#[allow(clippy::too_many_lines)]"
        )
    ]
    info = {
        "manifest": digest(manifest),
        "runner": digest(__file__),
        "witness": digest(HERE / "witness.rs"),
        "fault": digest(HERE / "fault.patch"),
        "fixture": sha256(fixture).hexdigest(),
        "cells": {},
    }
    env = {
        "CARGO_TARGET_DIR": str(out / "target"),
        "CARGO_PROFILE_TEST_DEBUG": "0",
        "CARGO_INCREMENTAL": "0",
        "PROPTEST_RNG_SEED": "757",
    }
    for arm in ["affected", "reference", *random.Random(757).sample(["fault", "clean"], 2)]:
        revision = case[arm] if arm in ("affected", "reference") else PORT
        tree = out / arm
        tree.mkdir()
        with sp.Popen(["git", "archive", revision], cwd=ROOT, stdout=sp.PIPE) as archive:
            sp.run(["tar", "-xm", "-C", tree], stdin=archive.stdout, check=True)
            if archive.wait():
                raise RuntimeError("git archive failed")
        if arm == "fault":
            sp.run(["git", "apply", "--unidiff-zero", HERE / "fault.patch"], cwd=tree, check=True)
        tests = tree / TEST
        if arm == "affected":
            tests.write_bytes(fixture + tests.read_bytes())
        with tests.open("ab") as f:
            f.write((HERE / "witness.rs").read_bytes())
        cell = info["cells"][arm] = {
            "revision": revision,
            "lock": digest(tree / "Cargo.lock"),
            "tests": digest(tests),
            "index": digest(tree / SQLITE / "observation/index.rs"),
            "runs": [],
        }
        cargo = ["cargo", "test", "--locked", "-p", "rustx-durable", "--lib"]
        setup, log = measure(tree, out, arm + "-setup", [*cargo, "--no-run", "--message-format=json"], **env)
        cell["setup"] = setup
        save(out / "results.json", info)
        if setup["exit"]:
            raise RuntimeError(log[-1600:])
        (binary,) = [
            Path(r["executable"])
            for r in (json.loads(line) for line in log.splitlines() if line.startswith("{"))
            if r.get("executable") and r["target"]["name"] == "rustx_durable"
        ]
        cell["binary"] = digest(binary)
        for rep in (1, 2):
            row, log = measure(tree, out, f"{arm}-{rep}", [binary, CASE, "--nocapture"], **env)
            row["command"][0] = binary.name
            row["diagnostics"] = [
                line for line in log.splitlines() if "on reopen at" in line or line.startswith("test ")
            ]
            cell["runs"].append(row)
            save(out / "results.json", info)
    for arm, cell in info["cells"].items():
        faulty = arm in ("affected", "fault")
        for row in cell["runs"]:
            text = "\n".join(row["diagnostics"])
            if not (
                row["exit"] == (101 if faulty else 0)
                and "renderable on reopen at 13000" in text
                and ("unreachable body on reopen at 15500" if faulty else "renderable on reopen at 15500")
                in text
            ):
                raise SystemExit(f"Unconfirmed {arm}")


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())
