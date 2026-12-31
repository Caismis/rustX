#!/usr/bin/env python3
"""Deterministic regressions for test-support/rust_test_shards.py."""

from __future__ import annotations

import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOL = HERE / "rust_test_shards.py"
sys.path.insert(0, str(HERE))
import rust_test_shards  # noqa: E402

FAKE_HARNESS = """#!/usr/bin/env python3
import sys
NAMES = ["alpha::one", "alpha::two", "beta::slow", "gamma::should_panic_test"]
args = sys.argv[1:]
names = []
skip_next = False
for a in args:
    if skip_next:
        skip_next = False
        continue
    if a == "--format":
        skip_next = True
        continue
    if not a.startswith("-"):
        names.append(a)
exact = "--exact" in args
if "--list" in args:
    if "--ignored" in args:
        print("zeta::ignored_test: test")
    else:
        # Stable libtest marks #[ignore]d tests identically in terse
        # --list output: the runnable set is all names minus --ignored.
        for n in NAMES + ["zeta::ignored_test"]:
            if not names or any(f in n for f in names):
                print(f"{n}: test")
    sys.exit(0)
selected = [n for n in NAMES if n in names] if exact else NAMES
if "beta::slow" in selected and "WARN_SLOW" in __import__("os").environ:
    print("test beta::slow has been running for over 60 seconds")
for n in selected:
    mark = "FAILED" if n == "beta::slow" and "FAIL_SLOW" in __import__("os").environ else "ok"
    if n == "gamma::should_panic_test":
        # libtest's real marker for #[should_panic] tests.
        print(f"test {n} - should panic ... {mark}")
    else:
        print(f"test {n} ... {mark}")
sys.exit(0)
"""

WRITING_FAIL_HARNESS = FAKE_HARNESS.replace(
    'mark = "FAILED" if n == "beta::slow" and "FAIL_SLOW" in __import__("os").environ else "ok"',
    'mark = "FAILED" if n == "beta::slow" else "ok"',
)


def write_harness(directory: Path, name: str, body: str = FAKE_HARNESS) -> Path:
    path = directory / name
    path.write_text(body)
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return path


class ShardToolCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="rts-"))
        self.prepared = self.tmp / "prepared"
        self.prepared.mkdir()
        write_harness(self.prepared, "lib-harness")
        self.spec = self.tmp / "spec.json"
        self.spec.write_text(json.dumps([
            {"name": "lib", "harness": "lib:fixture", "libtest_args": []},
        ]))
        self.root = self.tmp / "repo"
        self.root.mkdir()
        (self.root / "Cargo.lock").write_text("lock")
        self.manifest = self.tmp / "manifest.json"
        self.env = os.environ.copy()
        self.env.pop('GITHUB_SHA', None)
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        subprocess.run(['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid',
                        'commit', '--allow-empty', '-qm', 'fixture'], cwd=self.root, check=True)
        result = self.tool('manifest', '--root', str(self.root), '--features', 'all-features',
                           '--out', str(self.manifest))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.inventory_dir = self.tmp / "inventory"

        self.receipt = self.tmp / 'cargo.json'
        self.write_receipt()

    def write_receipt(self, binaries=None):
        harness = self.prepared / 'lib-harness'
        row = {'reason': 'compiler-artifact', 'profile': {'test': True},
               'target': {'kind': ['lib'], 'name': 'fixture'}, 'executable': str(harness),
               'rustx_sha256': hashlib.sha256(harness.read_bytes()).hexdigest()}
        finish = {'reason': 'build-finished', 'success': True, 'rustx_binaries': binaries or {},
                  'rustx_head': json.loads(self.manifest.read_text())['git_head']}
        self.receipt.write_text(json.dumps(row) + '\n' + json.dumps(finish))

    def test_archive_contains_only_selected_harnesses_and_their_companions(self):
        debug = self.prepared / 'target/debug'
        debug.mkdir(parents=True)
        original = write_harness(debug, 'companion')
        sibling = self.prepared / 'companion'
        os.link(original, sibling)
        write_harness(debug, 'unrelated')
        self.write_receipt({'companion': hashlib.sha256(original.read_bytes()).hexdigest()})
        self.make_inventory()
        archive = self.tmp / 'lane.tar'
        subprocess.run(['tar', 'cf', archive, '-T', self.inventory_dir / 'paths'], cwd=self.prepared, check=True)
        unpacked = self.tmp / 'restored'
        unpacked.mkdir()
        subprocess.run(['tar', 'xf', archive], cwd=unpacked, check=True)
        packed = unpacked / 'companion'
        self.assertTrue(packed.samefile(unpacked / 'target/debug/companion'))
        self.assertFalse(packed.samefile(original))
        self.assertFalse((unpacked / 'target/debug/unrelated').exists())
        self.assertTrue(os.access(packed, os.X_OK))
        self.prepared = unpacked
        self.assertEqual(self.run_shard(0, self.tmp / 'runs').returncode, 0)
        packed.write_text('changed')
        self.assertIn('sha256 mismatch', self.run_shard(1, self.tmp / 'runs').stderr)

    def tool(self, *argv: str, cwd: Path | None = None) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, str(TOOL), *argv],
            cwd=cwd or self.tmp,
            capture_output=True, text=True,
            env=self.env,
        )

    def make_inventory(self, shards: int = 2) -> dict:
        result = self.tool(
            "inventory", "--cargo-json", str(self.receipt),
            "--manifest", str(self.manifest),
            "--prepared", str(self.prepared),
            "--spec", str(self.spec),
            "--shards", str(shards),
            "--out", str(self.inventory_dir),
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads((self.inventory_dir / "inventory.json").read_text())

    def run_shard(self, shard: int, runs: Path) -> subprocess.CompletedProcess:
        return self.tool(
            "run",
            "--manifest", str(self.manifest),
            "--prepared", str(self.prepared),
            "--inventory", str(self.inventory_dir / "inventory.json"),
            "--spec", str(self.spec), "--features", "all-features",
            "--profile", "test", "--root", str(self.root),
            "--shard", str(shard),
            "--report", str(runs / f"shard-{shard}" / "report.json"),
        )

    def verify(self, runs: Path) -> subprocess.CompletedProcess:
        return self.tool(
            "verify",
            "--inventory", str(self.inventory_dir / "inventory.json"),
            "--runs", str(runs),
        )

    def test_happy_path_all_shards_cover_each_test_once(self) -> None:
        self.make_inventory(shards=2)
        runs = self.tmp / "runs"
        for shard in range(2):
            self.assertEqual(self.run_shard(shard, runs).returncode, 0)
        result = self.verify(runs)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("4 tests", result.stdout)

    def test_wrong_artifact_identity_is_rejected(self) -> None:
        self.make_inventory()
        manifest = json.loads(self.manifest.read_text())
        manifest["git_head"] = "another-commit"
        self.manifest.write_text(json.dumps(manifest))
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("different commit", result.stderr)

    def test_foreign_lockfile_is_rejected(self) -> None:
        self.make_inventory()
        (self.root / "Cargo.lock").write_text("changed")
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Cargo.lock changed", result.stderr)

    def test_feature_config_mismatch_is_rejected(self) -> None:
        self.make_inventory()
        manifest = json.loads(self.manifest.read_text())
        manifest["features"] = "default-features"
        self.manifest.write_text(json.dumps(manifest))
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("different features", result.stderr)

    def test_cross_platform_artifact_is_rejected(self) -> None:
        # A manifest minted on macOS must be refused on Linux (and vv).
        self.make_inventory()
        manifest = json.loads(self.manifest.read_text())
        manifest["runner_os"] = (
            "Darwin" if __import__("platform").system() == "Linux" else "Linux"
        )
        self.manifest.write_text(json.dumps(manifest))
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("different OS", result.stderr)

    def test_package_selection_change_is_rejected(self) -> None:
        self.spec.write_text(json.dumps([
            {"name": "lib", "harness": "lib:fixture", "libtest_args": []},
            {"name": "removed", "harness": "test:removed-target",
             "libtest_args": []},
        ]))
        result = self.tool(
            "inventory", "--cargo-json", str(self.receipt),
            "--manifest", str(self.manifest),
            "--prepared", str(self.prepared),
            "--spec", str(self.spec),
            "--shards", "2",
            "--out", str(self.inventory_dir),
        )
        self.assertEqual(result.returncode, 1)

    def test_incompatible_flags_and_target_are_rejected(self):
        self.make_inventory()
        self.env['RUSTFLAGS'] = '--cfg rustx_loom'
        self.assertIn('different flags', self.run_shard(0, self.tmp / 'runs').stderr)
        self.env = {k: v for k, v in os.environ.items() if k != 'GITHUB_SHA'}
        manifest = json.loads(self.manifest.read_text())
        manifest['target_triple'] += '-foreign'
        self.manifest.write_text(json.dumps(manifest))
        self.assertIn('different target_triple', self.run_shard(0, self.tmp / 'runs').stderr)

    def test_changed_spec_or_lost_assignment_is_rejected_before_execution(self):
        self.make_inventory()
        self.spec.write_text('[]')
        self.assertIn('inventory identity mismatch', self.run_shard(0, self.tmp / 'runs').stderr)
        self.assertFalse((self.tmp / 'runs').exists())

    def test_lost_assignment_is_rejected_before_execution(self):
        inventory = self.make_inventory()
        inventory['shards'][1].pop()
        (self.inventory_dir / 'inventory.json').write_text(json.dumps(inventory))
        self.assertIn('partition', self.run_shard(0, self.tmp / 'runs').stderr)
        self.assertFalse((self.tmp / 'runs').exists())

    def test_tampered_harness_is_rejected(self) -> None:
        self.make_inventory()
        write_harness(self.prepared, "lib-harness", WRITING_FAIL_HARNESS)
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("sha256 mismatch", result.stderr)

    def test_missing_shard_report_fails_verify(self) -> None:
        self.make_inventory(shards=2)
        runs = self.tmp / "runs"
        self.assertEqual(self.run_shard(0, runs).returncode, 0)
        result = self.verify(runs)
        self.assertEqual(result.returncode, 1)
        self.assertIn("no report from shard(s) ['1']", result.stderr)
        self.assertIn("test never executed", result.stderr)

    def test_duplicate_execution_in_one_process_fails(self) -> None:
        write_harness(self.prepared, "lib-harness",
                      FAKE_HARNESS.replace("for n in selected:", "for n in selected * 2:"))
        self.write_receipt()
        self.make_inventory(shards=1)
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("duplicate execution", result.stderr)

    def test_duplicate_execution_fails_verify(self) -> None:
        self.make_inventory(shards=1)
        runs = self.tmp / "runs"
        self.run_shard(0, runs)
        report = json.loads((runs / "shard-0" / "report.json").read_text())
        report["results"]["lib-harness::alpha::one"] = "ok"
        report["shard"] = 1
        (runs / "shard-1").mkdir()
        (runs / "shard-1" / "report.json").write_text(json.dumps(report))
        result = self.verify(runs)
        self.assertEqual(result.returncode, 1)
        self.assertIn("executed 2 times", result.stderr)

    def test_incomplete_execution_fails_verify(self) -> None:
        self.make_inventory(shards=1)
        runs = self.tmp / "runs"
        self.run_shard(0, runs)
        report = json.loads((runs / "shard-0" / "report.json").read_text())
        del report["results"]["lib-harness::beta::slow"]
        (runs / "shard-0" / "report.json").write_text(json.dumps(report))
        result = self.verify(runs)
        self.assertEqual(result.returncode, 1)
        self.assertIn("never executed", result.stderr)

    def test_shard_failure_is_reported_and_recorded(self) -> None:
        self.make_inventory(shards=1)
        runs = self.tmp / "runs"
        env = dict(self.env, FAIL_SLOW="1")
        result = subprocess.run(
            [sys.executable, str(TOOL), "run",
             "--manifest", str(self.manifest),
             "--prepared", str(self.prepared),
             "--inventory", str(self.inventory_dir / "inventory.json"),
             "--spec", str(self.spec), "--features", "all-features",
            "--profile", "test", "--root", str(self.root),
             "--shard", "0",
             "--report", str(runs / "shard-0" / "report.json")],
            capture_output=True, text=True, env=env,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("FAILED lib-harness::beta::slow", result.stderr)
        verify = self.verify(runs)
        self.assertEqual(verify.returncode, 1)
        self.assertIn("beta::slow -> FAILED", verify.stderr)

    def test_run_rejects_unexecuted_test_names(self) -> None:
        self.make_inventory(shards=1)
        runs = self.tmp / "runs"
        report_path = runs / "shard-0" / "report.json"
        self.run_shard(0, runs)
        harness = self.prepared / "lib-harness"
        harness.write_text(harness.read_text().replace(
            'selected = [n for n in NAMES if n in names] if exact else NAMES',
            'selected = [n for n in NAMES if n in names and n != "alpha::two"]'
            ' if exact else NAMES',
        ))
        self.write_receipt()
        self.inventory_dir = self.tmp / "inventory2"
        self.make_inventory(shards=1)
        result = self.tool(
            "run",
            "--manifest", str(self.manifest),
            "--prepared", str(self.prepared),
            "--inventory", str(self.inventory_dir / "inventory.json"),
            "--spec", str(self.spec), "--features", "all-features",
            "--profile", "test", "--root", str(self.root),
            "--shard", "0",
            "--report", str(report_path),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("did not execute", result.stderr)

    def test_slow_tests_take_the_wall_time_of_their_parallel_batch(self) -> None:
        self.make_inventory(shards=1)
        runs = self.tmp / "runs"
        self.env["WARN_SLOW"] = "1"
        self.assertEqual(self.run_shard(0, runs).returncode, 0)
        durations = json.loads((runs / "shard-0" / "report.json").read_text())["durations"]
        self.assertEqual(len(set(durations.values())), 1)
        self.assertEqual(len(durations), 4)

        quick = (8.0, ["h::a", "h::b", "h::c", "h::d"], set())
        slow = (100.0, ["h::e", "h::f", "h::g", "h::s", "h::t"], {"h::s", "h::t"})
        self.assertEqual(rust_test_shards.batch_durations([quick, slow]), {
            "h::a": 2.0, "h::b": 2.0, "h::c": 2.0, "h::d": 2.0,
            "h::e": 2.0, "h::f": 2.0, "h::g": 2.0, "h::s": 47.0, "h::t": 47.0,
        })

    def test_sparse_batches_cannot_overallocate_the_next_batch(self) -> None:
        durations = rust_test_shards.batch_durations([
            (50.0, ["alone"], set()),
            (61.0, ["first", "second", "slow"], {"slow"}),
        ])
        self.assertAlmostEqual(sum(durations.values()), 111.0)
        self.assertGreaterEqual(durations["slow"], durations["first"])

    def test_weights_average_each_test_over_runs(self) -> None:
        for run, seconds in (("one", 1.0), ("two", 3.0)):
            report = self.tmp / run / "shard-0" / "report.json"
            report.parent.mkdir(parents=True)
            durations = {"lib-a::t": seconds, "lib-b::t": seconds / 2}
            if run == "one":
                durations["lib-a::only"] = 5.0
            report.write_text(json.dumps({"durations": durations}))
        out = self.tmp / "weights.json"
        result = self.tool("weights", "--runs", str(self.tmp / "one"), str(self.tmp / "two"),
                           "--out", str(out))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(out.read_text()), {"t": 2.0, "only": 5.0})

    def test_missing_harness_fails(self) -> None:
        self.make_inventory(shards=1)
        (self.prepared / "lib-harness").unlink()
        result = self.run_shard(0, self.tmp / "runs")
        self.assertEqual(result.returncode, 1)
        self.assertIn("missing harness", result.stderr)


if __name__ == "__main__":
    unittest.main()
