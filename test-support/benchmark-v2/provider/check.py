"""Reconstruct provider witness inputs and audit observations without building Rust."""

import csv
import json
import random
import tempfile
from hashlib import sha256
from pathlib import Path

from discovery import generate
from run import EXPECTED, HERE, PORT, prepare, sha


def verify():
    records = iter(map(json.loads, (HERE / "runs.jsonl").read_text().splitlines()))
    metadata = next(records)
    if metadata["port"] != PORT or metadata["seed"] != 757:
        raise ValueError("unexpected provider port or seed")
    exclusions = json.loads((HERE / "exclusions.json").read_text())
    rng = random.Random(757)
    with (HERE.parent / "public.tsv").open() as manifest:
        for row in csv.DictReader(manifest, delimiter="\t"):
            case = row["case"]
            if case not in EXPECTED:
                continue
            if sha256(generate(case)).hexdigest() != exclusions[case]["sha256"]:
                raise ValueError(f"{case} discovery patch changed")
            patch = f"{case}.patch"
            if metadata["sha256"][patch] != sha(HERE / patch):
                raise ValueError(f"{case} port changed")
            for stage in ("history", "port"):
                commands = []
                for arm, ref in enumerate(("affected", "reference")):
                    build = next(records)
                    revision = row[ref] if stage == "history" else PORT
                    with tempfile.TemporaryDirectory() as tmp:
                        tree = Path(tmp)
                        cmd, args, digest = prepare(tree, case, revision, stage == "port" and arm == 0)
                        lock = sha(tree / "Cargo.lock")
                    expected = {
                        "case": case,
                        "stage": stage,
                        "arm": ("faulty", "clean")[arm],
                        "exit": 0,
                        "revision": revision,
                        "adapted_witness_sha256": digest,
                        "lock_sha256": lock,
                        "command": cmd,
                    }
                    if any(build.get(k) != v for k, v in expected.items()):
                        raise ValueError(f"unmatched {case} {stage} build {arm}")
                    commands.append(["./witness", *args])
                for rep in (1, 2):
                    for arm in rng.sample([0, 1], 2):
                        run = next(records)
                        expected = {
                            "case": case,
                            "stage": stage,
                            "arm": ("faulty", "clean")[arm],
                            "exit": 0,
                            "command": commands[arm],
                            "repetition": rep,
                            "observed": [EXPECTED[case][arm]],
                            "match": True,
                        }
                        if any(run.get(k) != v for k, v in expected.items()):
                            raise ValueError(f"unmatched {case} {stage} observation {arm} {rep}")
            print(case, "qualified")
    if next(records, None) is not None:
        raise ValueError("unexpected provider results")


if __name__ == "__main__":
    verify()
