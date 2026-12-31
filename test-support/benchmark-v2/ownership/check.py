"""Audit saved observations without building or executing a Rust suite."""

import json
import subprocess as sp
import tempfile
from collections import defaultdict
from pathlib import Path

from run import CASES, HERE, PORT, ROOT, TESTS, digest, prepare


def git(*args):
    return sp.check_output(["git", *args])


def witness_digest(case, cell, revision):
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp)
        for path in [
            TESTS,
            ROOT.with_suffix(".rs"),
            ROOT / "drain.rs",
            Path("src/runtime/workflow/scheduled/executor.rs"),
            Path("src/lib.rs"),
        ]:
            dest = src / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(git("show", f"{revision}:{path}"))
        return prepare(src, case, cell in ("fault", "clean"), cell)


def verify():
    discovery = json.loads((HERE / "discovery.json").read_text())
    attempts = defaultdict(list)
    for line in (HERE / "runs.jsonl").read_text().splitlines():
        row = json.loads(line)
        attempts[row["case"], row["cell"], row["attempt"]].append(row)
    complete = True
    for case, registration in CASES.items():
        exclusion = HERE / f"{case}.discovery.patch"
        assert digest(exclusion.read_bytes()) == discovery[case]["sha256"]
        git("apply", "--check", str(exclusion))
        patch = HERE / f"{case}.patch"
        git("apply", "--check", str(patch))
        signatures = json.loads((HERE / f"{case}.json").read_text())
        for cell in ["affected", "reference", "fault", "clean"]:
            revision = registration.get(cell, PORT)
            lock = digest(git("show", f"{revision}:Cargo.lock"))
            bad = cell in ("affected", "fault")
            selector = f"runtime::conversation_runtime::issue606_tests::external_{case}"
            matched = False
            witness = witness_digest(case, cell, revision)
            for (name, arm, attempt), rows in attempts.items():
                if (name, arm) != (case, cell):
                    continue
                for row in rows:
                    assert row["revision"] == revision and row["lock"] == lock
                    assert row["patch"] == (digest(patch.read_bytes()) if arm == "fault" else None)
                    assert row["witness"] == rows[0]["witness"]
                if [r["stage"] for r in rows] != ["build", "1", "2"] or rows[0]["status"]:
                    print(attempt, "build or execution incomplete", rows[0]["status"])
                    continue
                matches = []
                for row in rows[1:]:
                    log = row["log"]
                    observed = [s for s in log.splitlines() if s.startswith("OWNERSHIP ")]
                    assert observed == row["observations"]
                    verdict = "FAILED" if bad else "ok"
                    matches.append(
                        row["command"][1:] == ["--exact", selector, "--nocapture"]
                        and row["status"] == (101 if bad else 0)
                        and "running 1 test" in log
                        and f"test {selector} ... {verdict}" in log
                        and observed == signatures["bad" if bad else "good"]
                    )
                    assert matches[-1] == row["match"]
                print(attempt, [r["status"] for r in rows[1:]], matches)
                if all(matches):
                    assert rows[0]["witness"] == witness
                    matched = True
            if not matched:
                print(case, cell, "unavailable")
                complete = False
    return complete


if __name__ == "__main__":
    raise SystemExit(0 if verify() else 1)
