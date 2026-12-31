"""Regression checks for the Rust replay audit. No Rust build required."""

import fcntl
import json
import os
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import rust_witness as runner


class RustWitness(unittest.TestCase):
    def test_shared_target_rejected_before_extracting_a_revision(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "target"
            target.mkdir()
            alias = root / "alias"
            alias.symlink_to(target)
            with (target / ".benchmark-v2.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                with patch.dict(os.environ, CARGO_TARGET_DIR=str(alias)):
                    with self.assertRaisesRegex(SystemExit, "Another witness"):
                        runner.replay(root / "busy", {}, b"", "", "", "scan")
            with patch.dict(os.environ, CARGO_TARGET_DIR=str(alias)):
                runner.replay(root / "free", {}, b"", "", "", "scan")

    def test_clean_exit_requires_the_selected_test(self):
        rows = (runner.HERE / "reminders/pilot.jsonl").read_text().splitlines()
        clean = next(row for row in map(json.loads, rows) if row["side"] == "clean" and row["step"] == 1)
        self.assertEqual(clean["exit"], 0)
        self.assertIn("running 0 tests", clean["log"])
        with self.assertRaises(AssertionError):
            runner.observe("reminders", "clean", clean["log"], clean["exit"], clean["command"][-2])

    def test_goal_requires_both_observations_and_the_specific_failure(self):
        rows = (runner.HERE / "goal/runs.jsonl").read_text().splitlines()
        for row in map(json.loads, rows):
            if row["step"] != 1:
                continue
            side, log, status, test = row["side"], row["log"], row["exit"], row["command"][-2]
            runner.observe("goal", side, log, status, test)
            edited = "Paused@4" if status else "Active@3"
            changes = [
                ("Paused@3", "Active@2"),
                ("Paused@4", "Active@3") if status else ("Active@3", "Paused@4"),
                (f"settled_goal={edited} rounds=1", f"settled_goal={edited} rounds=2"),
                ("requests=1", "requests=2"),
                ("attempt-0", "attempt-1"),
                ("settled=true", "settled=false"),
                ("id=goal-1", "id=goal-2"),
                ("adopted=2", "adopted=3"),
            ]
            if side in ("affected", "fault"):
                changes.extend([
                    ("assertion `left == right` failed", "timeout"),
                    ("phase: Paused", "phase: Active"),
                    ("revision: 3", "revision: 4"),
                ])
            for old, new in changes:
                with self.subTest(side=side, field=old):
                    self.assertIn(old, log)
                    with self.assertRaises(AssertionError):
                        runner.observe("goal", side, log.replace(old, new, 1), status, test)
            for edit in ("false", "true"):
                missing = "\n".join(line for line in log.splitlines() if not line.startswith(f"goal366 edit={edit}"))
                with self.assertRaises(AssertionError):
                    runner.observe("goal", side, missing, status, test)

    def test_replay_requires_repetitions_in_manifest_order_and_a_matching_diagnostic(self):
        source = "tests/scripted/agent/tool_scheduling.rs"
        test = "scripted_suites::agent::tool_scheduling::rejected_call_between_siblings"
        rows = list(map(json.loads, (runner.HERE / "preflight/runs.jsonl").read_text().splitlines()))
        with TemporaryDirectory() as tmp, patch.object(sys, "argv", ["replay.py", tmp]), patch.object(runner, "replay"):
            def audit(records):
                Path(tmp, "runs.jsonl").write_text("\n".join(map(json.dumps, records)))
                runner.run("preflight", source, test)

            audit(rows)
            with self.assertRaises(ValueError):
                audit(rows[:-1])
            with self.assertRaises(AssertionError):
                audit(rows[3:6] + rows[:3] + rows[6:])
            log = "\n".join(line for line in rows[1]["log"].splitlines() if not line.startswith("SIBLING"))
            rows[1].update(log=log, output=runner.digest(log.encode()))
            with self.assertRaises(AssertionError):
                audit(rows)


if __name__ == "__main__":
    unittest.main()
