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
