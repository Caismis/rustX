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


MAC_ONLY = ("test/deliveries.test.ts", "requests 0600 under an inherited macOS ACL, which Save neither strips nor rewrites")
RESELECTION = "failed reconnect reselection: A and B retain separate structured receipt drafts"
DEEP_EQUAL = "Expected values to be strictly deep-equal:"
EMPTY = "a structured draft is executable even when its editable tail is empty"
DRAFT_ASSERTIONS = {
    **{
        f"reconnect input intent: structured Queue keeps ordered blocks, {tail} tail, {first} first":
            DEEP_EQUAL if tail == "nonempty" else "a Queue with confirmed blocks remains executable with an empty tail"
        for tail in ("empty", "nonempty")
        for first in ("intent", "repair")
    },
    "structured reconnect draft: held Attach, nonempty tail": DEEP_EQUAL,
    "structured reconnect draft: held Attach, empty tail": EMPTY,
    **{
        f"structured reconnect draft: {action} restores ordered input, {tail}": message
        for action in ("intent rejection", "attachment failure", "withdrawal")
        for tail, message in (
            ("nonempty tail", DEEP_EQUAL), ("nonempty tail, newer typing", DEEP_EQUAL), ("empty tail", EMPTY)
        )
    },
    "focus metadata draft ownership: failed reconnect cannot carry its bound receipt into a newly selected Conversation":
        "the original receipt stays recoverable only under its actual X draft",
    "prepared draft ownership: navigating an edited restored upload draft does not validate Send":
        "Expected values to be strictly equal:",
    **{
        f"prepared draft ownership: {action} ordered receipts{suffix}": "all retained input remains visible and editable"
        for action in ("successful attach merges", "refused subscription retains")
        for suffix in ("", " without laundering edited P")
    },
    "prepared draft ownership: refused subscription retains ordered receipts with unambiguous edits": EMPTY,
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
    skips = Counter([MAC_ONLY])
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
            require(mode == "retention" and len(hits) == 1, f"unclassified {key}")
            seen = set()
            for check in failures:
                if check is hits[0]:
                    continue
                path, title, _, message, kind = check
                if case == "uncertain":
                    valid = (title, message, kind) == ("Session configuration status", "1 subtest failed", "subtestsFailed")
                elif title == RESELECTION:
                    valid = kind == "testTimeoutFailure" and message == "test timed out after 30000ms"
                else:
                    valid = kind == "testCodeFailure" and DRAFT_ASSERTIONS.get(title) == (message or "").partition("\n")[0]
                require(path == file and valid and title not in seen, f"unclassified {key}: {title}")
                seen.add(title)
        if state == "fault":
            observed.setdefault((case, mode, arm), []).append(bool(hits))
    for key, values in observed.items():
        require(values[0] == values[1], f"conflicting {key}")
        print(*key, "detected" if values[0] else "missed")


if __name__ == "__main__":
    audit(Path(sys.argv[1]))
