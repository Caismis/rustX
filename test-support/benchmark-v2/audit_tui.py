"""Check recorded TUI histories, including exclusions and duplicate test names."""

import gzip
import json
import random
import subprocess
import sys
import tempfile
from collections import Counter
from hashlib import sha256
from pathlib import Path

from tui_trials import BASE, HERE, ROOT, TARGET, digest, select
from verify import require

GENERATED = Counter(
    [
        (
            "test/deliveries.test.ts",
            "keeps keyboard selection and settlement identity within the terminal width",
        ),
        ("test/number-wire.test.ts", "compares binary64 and i64 with Rust and independent decimal bounds"),
    ]
)
EXPECTED = {
    "draft": (
        "test/startup.test.ts",
        "structured reconnect draft: a captured Send preserves newer typing without reusing its upload",
        "confirmed-draft-token",
    ),
    "uncertain": (
        "test/status.test.ts",
        "never claims the previous configuration was kept for an uncertain commit",
        "previous kept",
    ),
}


def schedule():
    rng = random.Random(757)
    for case in EXPECTED:
        for mode in ["retention", "discovery"]:
            for repeat in [1, 2]:
                for arm in rng.sample(["baseline", "combined"], 2):
                    for state in rng.sample(["clean", "fault"], 2):
                        yield case, mode, repeat, arm, state


def audit(archive):
    data = json.loads(gzip.decompress(archive.read_bytes()))
    require(data["revision"] == TARGET and data["baseline"] == BASE, "revisions")
    require(
        data["runner"] == digest(HERE / "tui_trials.py")
        and data["reporter"] == digest(HERE / "tui-reporter.mjs"),
        "TUI runner",
    )
    cells = json.loads((HERE / "tui/evidence.json").read_text())["cells"]
    require(
        data["lock"] == cells["draft"]["clean"]["sha256"]["tui/pnpm-lock.yaml"]
        and data["protocol"] == cells["draft"]["clean"]["sha256"]["protocol/app-server/pnpm-lock.yaml"],
        "lockfiles",
    )
    for key, mapping in data["sources"].items():
        require(sha256(json.dumps(mapping, sort_keys=True).encode()).hexdigest() == key, "source digest")
    with tempfile.TemporaryDirectory() as tmp:
        tree = Path(tmp)
        with subprocess.Popen(
            ["git", "archive", TARGET, "tui/src", "tui/test"], cwd=ROOT, stdout=subprocess.PIPE
        ) as archive_process:
            subprocess.run(["tar", "-xm", "-C", tree], stdin=archive_process.stdout, check=True)
            require(archive_process.wait() == 0, "TUI archive")
        checked = {}
        for run in data["runs"]:
            key = tuple(run[k] for k in ("case", "mode", "arm", "state"))
            if key not in checked:
                checked[key] = select(tree, *key)
            require(checked[key] == data["sources"][run["sources"]], f"changed TUI sources {key}")
    reference = None
    skips = None
    observed = {}
    for key, run in zip(schedule(), data["runs"], strict=True):
        require(tuple(run[k] for k in ("case", "mode", "repeat", "arm", "state")) == key, "schedule")
        case, mode, _, arm, state = key
        inputs = data["sources"][run["sources"]]
        qualification = cells[case]["port" if state == "fault" else "clean"]["sha256"]
        exclusion = cells[case]["discovery"]
        for name, value in qualification.items():
            if name == exclusion["file"] and mode == "discovery":
                value = exclusion["discoverySHA256"]
            if name.endswith(".ts"):
                require(inputs[name] == value, name)
        inventory = Counter(tuple(c[:2]) for c in run["checks"])
        skipped = Counter(tuple(c[:2]) for c in run["checks"] if c[2] == "skipped")
        if reference is None:
            reference = inventory.copy()
            skips = skipped
        expected = reference.copy()
        if mode == "discovery":
            expected.subtract(
                (exclusion["file"].removeprefix("tui/"), name.split(" / ")[-1])
                for name in exclusion["removed"]
            )
        if arm == "baseline":
            expected.subtract(GENERATED)
        require(inventory == expected and skipped == skips, f"{key}: incomplete or changed inventory")
        require(all(c[2] in ("passed", "failed", "skipped") for c in run["checks"]), f"invalid status {key}")
        failures = [c for c in run["checks"] if c[2] == "failed"]
        require(run["exit"] == int(bool(failures)) and run["seconds"] > 0, str(key))
        if state == "clean":
            require(not failures, f"failed control {key}")
        file, name, diagnostic = EXPECTED[case]
        hits = [
            c
            for c in failures
            if c[:2] == [file, name] and c[4] == "testCodeFailure" and diagnostic in (c[3] or "")
        ]
        if failures:
            require(len(hits) == 1 and all(c[0] == file for c in failures), f"unclassified {key}")
        if state == "fault":
            observed.setdefault((case, mode, arm), []).append(bool(hits))
    for key, values in observed.items():
        require(values[0] == values[1], f"conflicting {key}")
        print(*key, "detected" if values[0] else "missed")


if __name__ == "__main__":
    audit(Path(sys.argv[1]))
