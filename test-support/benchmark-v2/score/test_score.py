import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
import aggregate  # noqa: E402
import cells  # noqa: E402

CI = """name: CI

on:
  push:
    branches:
      - main

env:
  NODE_VERSION: "24.22.0"

jobs:
  plan:
    name: Verification plan
    runs-on: ubuntu-26.04
    steps:
      - run: python3 plan

  notifications:
    name: Notification metadata and signing
    runs-on: ubuntu-26.04
    steps:
      - run: echo ${{ secrets.LARK }}

  rust-contracts:
    name: Contracts and boundary builds (Linux)
    needs: plan
    if: fromJSON(needs.plan.outputs.run)['rust-contracts']
    timeout-minutes: 90
    steps:
      - &download
        uses: actions/download-artifact@v8
      - uses: Swatinem/rust-cache@v2
        with:
          save-if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}

  # Shards consume the shared build.
  rust-contracts-shard:
    name: Deterministic contracts (shard ${{ matrix.shard }}/3)
    needs: [plan, rust-contracts]
    if: fromJSON(needs.plan.outputs.run)['rust-contracts-shard']
    timeout-minutes: 60
    steps:
      - *download

  rust-contracts-report:
    name: Deterministic contracts coverage
    needs: [plan, rust-contracts, rust-contracts-shard]
    if: ${{ !cancelled() && needs.plan.result == 'success' && fromJSON(needs.plan.outputs.run)['rust-contracts-report'] }}
    steps:
      - run: verify

  rust-boundaries-report:
    name: Boundary suites coverage
    needs:
      - plan
      - rust-contracts
    if: ${{ !cancelled() && needs.plan.result == 'success' && fromJSON(needs.plan.outputs.run)['rust-boundaries-report'] }}
    steps:
      - run: verify

  browser-shard:
    name: Browser acceptance (shard ${{ matrix.shard }}/${{ strategy.job-total }})
    needs: [plan]
    strategy:
      matrix:
        shard: ${{ fromJSON(needs.plan.outputs.browser).shards }}
    steps:
      - run: test
"""


class Workflow(unittest.TestCase):
    def test_root_keeps_the_needs_closure_without_plan_or_notifications(self):
        text, jobs = cells.score_workflow(CI, ("root",))
        self.assertEqual(jobs, ["rust-contracts", "rust-contracts-shard", "rust-contracts-report", "rust-boundaries-report"])
        data = yaml.safe_load(text)
        self.assertEqual(data[True], {"push": {"branches": ["score/**"]}})
        self.assertEqual(data["env"], {"NODE_VERSION": "24.22.0", "PROPTEST_RNG_SEED": "757", "RUSTX_FC_SEED": "757"})
        self.assertNotIn("needs.plan", text)
        self.assertNotIn("secrets", text)
        build = data["jobs"]["rust-contracts"]
        self.assertNotIn("needs", build)
        self.assertNotIn("if", build)
        self.assertEqual(build["timeout-minutes"], 90)
        self.assertIs(build["steps"][1]["with"]["save-if"], True)
        self.assertEqual(data["jobs"]["rust-contracts-shard"]["needs"], ["rust-contracts"])
        self.assertEqual(data["jobs"]["rust-contracts-shard"]["steps"][0], build["steps"][0])
        self.assertEqual(data["jobs"]["rust-contracts-report"]["if"], "${{ !cancelled() }}")
        self.assertEqual(data["jobs"]["rust-boundaries-report"]["needs"], ["rust-contracts"])
        self.assertIn("# Shards consume the shared build.", text)

    def test_web_shards_use_the_full_selection(self):
        ci = CI.replace("  browser-shard:", "  browser-report:\n    needs: [plan, browser-shard]\n    steps:\n      - run: r\n\n  browser-shard:")
        ci = ci.replace("\n  web-client:", "")
        ci += "\n  web-client:\n    needs: plan\n    steps:\n      - name: Deterministic\n        run: pnpm exec vitest run\n"
        text, jobs = cells.score_workflow(ci, ("web",))
        data = yaml.safe_load(text)
        self.assertEqual(sorted(jobs), ["browser-report", "browser-shard", "web-client"])
        self.assertEqual(data["jobs"]["browser-shard"]["strategy"]["matrix"]["shard"], [1, 2, 3, 4, 5, 6])
        steps = data["jobs"]["web-client"]["steps"]
        self.assertIn("--outputFile.json=score-report/vitest.json", steps[0]["run"])
        self.assertEqual(steps[-1]["with"]["name"], "score-vitest")

    def test_alias_without_anchor_and_unknown_owner_fail(self):
        ci = CI.replace("      - &download\n", "      - ")
        with self.assertRaisesRegex(ValueError, "aliases without anchors"):
            cells.score_workflow(ci, ("root",))
        with self.assertRaisesRegex(ValueError, "no per-test evidence"):
            cells.score_workflow(CI, ("tui",))


class Plan(unittest.TestCase):
    def test_subsets_keep_the_registered_random_order(self):
        full = list(cells.plan(set(cells.public_cases())))
        lock = list(cells.plan({"lock"}, ("discovery",), (1,)))
        self.assertEqual(lock, [c for c in full if c.case == "lock" and c.mode == "discovery" and c.rep == 1])
        self.assertEqual(len(full), 44 * 2 * 2 * 2 * 2)
        self.assertEqual({c.owners for c in lock}, {("root",)})
        self.assertEqual(lock[0].branch, f"score/lock-{lock[0].arm}-discovery-clean")
        for i in range(0, len(full), 2):
            self.assertEqual({full[i].arm, full[i + 1].arm}, set(cells.ARMS))

    def test_equal_trees_share_one_run_per_repetition(self):
        trees = {"a": "t1", "b": "t1", "c": "t2"}
        planned = [cells.Cell(case, ("root",), "base", "retention", "clean", rep) for rep in (1, 2) for case in "abc"]
        with mock.patch.object(cells, "build", lambda cell: (trees[cell.case], {})):
            rows = cells.manifest(planned)["cells"]
        self.assertEqual([r["status"] for r in rows], ["planned", "reused", "planned"] * 2)
        self.assertEqual(rows[1]["run"], "a-base-retention-clean-1")
        self.assertEqual(rows[4]["run"], "a-base-retention-clean-2")

    def test_missing_patch_is_unavailable(self):
        cell = cells.Cell("watch", ("execution", "root"), "combined", "discovery", "fault", 1)
        with mock.patch.object(cells, "build", side_effect=cells.Unavailable("watch has no fault patch")):
            (row,) = cells.manifest([cell])["cells"]
        self.assertEqual((row["status"], row["reason"]), ("unavailable", "watch has no fault patch"))

    def test_repetitions_are_distinct_commits_of_one_tree(self):
        tree = cells.git("rev-parse", f"{cells.PORT}^{{tree}}", cwd=cells.REPO)
        first = cells.rep_commit(tree, "score/x", 1)
        second = cells.rep_commit(tree, "score/x", 2, first)
        self.assertEqual(first, cells.rep_commit(tree, "score/x", 1))
        self.assertNotEqual(first, second)
        for sha in (first, second):
            self.assertEqual(cells.git("rev-parse", f"{sha}^{{tree}}", cwd=cells.REPO), tree)


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data))


class Evidence(unittest.TestCase):
    def artifacts(self, root, results, shards=(0, 1)):
        h = "target/debug/deps/rustx-0123456789abcdef"
        write(root / "rust-contracts-inventory/contracts-inventory/inventory.json", {
            "runnable": [f"{h}::a", f"{h}::b"],
            "harnesses": {h: {"runnable": ["a", "b"], "ignored": ["slow"]}},
            "shards": [[f"{h}::a"], [f"{h}::b"]],
        })
        for shard in shards:
            body = {k: v for k, v in results.items() if (k == "b") == (shard == 1)}
            write(root / f"rust-contracts-shard-{shard}/report.json", {
                "shard": shard, "results": {f"{h}::{k}": v for k, v in body.items()}})

    def test_inventory_counts_and_normalized_ids(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.artifacts(root, {"a": "ok", "b": "FAILED"})
            found = aggregate.evidence(root)
        self.assertEqual(found["discovered"], ["target/debug/deps/rustx::a", "target/debug/deps/rustx::b"])
        self.assertEqual(found["ignored"], ["target/debug/deps/rustx::slow"])
        self.assertEqual(found["failed"], ["target/debug/deps/rustx::b"])
        self.assertEqual(found["problems"], [])
        build = "target/debug/build/rustx/1e35f87479b34d30/out/contracts-1e35f87479b34d30::docs::links"
        self.assertEqual(aggregate.normalize(build), "target/debug/build/rustx/out/contracts::docs::links")

    def test_missing_shard_is_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.artifacts(root, {"a": "ok", "b": "ok"}, shards=(0,))
            found = aggregate.evidence(root)
        self.assertEqual(len(found["problems"]), 2)
        status, flags = aggregate.classify([], found | {"lanes": ["contracts", "boundaries"]}, ("root",), {})
        self.assertEqual(status, "incomplete")

    def test_member_logs_and_vitest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log = root / "score-members/client.log"
            log.parent.mkdir(parents=True)
            log.write_text("test watch::x ... ok\ntest watch::y ... FAILED\ntest z ... ignored\n")
            write(root / "score-vitest/vitest.json", {"testResults": [{
                "name": "/w/web-console/test/a.test.ts", "status": "failed",
                "assertionResults": [{"fullName": "t", "status": "failed"}]}]})
            found = aggregate.evidence(root)
        self.assertEqual(found["failed"], ["client/::watch::y", "vitest/test/a.test.ts > t"])
        self.assertIn("client/::z", found["ignored"])


def job(name, conclusion, minutes=1):
    return {"name": name, "base": name, "conclusion": conclusion,
            "started_at": "2026-12-30T00:00:00Z", "completed_at": f"2026-12-30T00:{minutes:02d}:00Z"}


class Classify(unittest.TestCase):
    complete = {"lanes": ["contracts", "boundaries"], "problems": [], "failed": []}

    def test_main_only(self):
        self.assertTrue(cells.main_only("on:\n  push:\n    branches:\n      - main\n  schedule:\n"))
        self.assertTrue(cells.main_only("on:\n  push:\n    branches: [main]\n    paths: [pages/**]\n"))
        self.assertTrue(cells.main_only("on:\n  schedule:\n    - cron: x\n"))
        self.assertFalse(cells.main_only("on:\n  push:\n  workflow_dispatch:\n"))
        self.assertFalse(cells.main_only("on:\n  push:\n    branches: ['**']\n"))

    def test_statuses(self):
        ok = [job("build", "success")]
        self.assertEqual(aggregate.classify(ok, self.complete, ("root",), {})[0], "pass")
        self.assertEqual(aggregate.classify(ok, self.complete | {"failed": ["x"]}, ("root",), {})[0], "fail")
        witness = aggregate.classify([job("Boundary suites coverage", "failure")], self.complete, ("root",), {})
        self.assertEqual(witness, ("pass", ["non-test job failed: Boundary suites coverage"]))
        self.assertEqual(aggregate.classify(ok, self.complete | {"lanes": ["contracts"]}, ("root",), {})[0], "infrastructure")
        self.assertEqual(aggregate.classify([job("build", "failure", 59)], self.complete, ("root",), {"build": 59})[0], "timeout")
        self.assertEqual(aggregate.classify([job("build", "cancelled")], self.complete, ("root",), {})[0], "timeout")

    def test_matrix_names_map_to_job_ids(self):
        names = {"rust-contracts-shard": "Deterministic contracts (shard ${{ matrix.shard }}/3)"}
        self.assertEqual(aggregate.job_base("Deterministic contracts (shard 2/3)", names), "rust-contracts-shard")
        self.assertIsNone(aggregate.job_base("Other", names))


class Score(unittest.TestCase):
    def run_(self, rep, status, failed=()):
        return {"rep": rep, "status": status, "failed": list(failed)}

    def test_cell_verdicts(self):
        s = aggregate.score_cell
        self.assertEqual(s("clean", [self.run_(1, "pass"), self.run_(2, "pass")])["verdict"], "clean passes")
        self.assertEqual(s("clean", [self.run_(1, "pass")])["verdict"], "pending")
        self.assertEqual(s("clean", [self.run_(1, "pass")], 1)["verdict"], "clean passes")
        fault = s("fault", [self.run_(1, "fail", ["x"]), self.run_(2, "fail", ["x"])])
        self.assertEqual((fault["verdict"], fault["signature"]), ("matched failures", ["x"]))
        conflict = s("fault", [self.run_(1, "fail", ["x"]), self.run_(2, "fail", ["y"])])
        self.assertEqual((conflict["verdict"], conflict["flags"]), ("flagged", ["conflicting repetitions"]))
        timeout = s("fault", [self.run_(1, "fail", ["x"]), self.run_(2, "timeout")])
        self.assertEqual(timeout["verdict"], "flagged")
        self.assertIn("rep 2: timeout", timeout["flags"])

    def test_detection_needs_clean_passes_and_matched_failures(self):
        def row(side, runs, need=2):
            return {"case": "lock", "arm": "combined", "mode": "discovery", "side": side, "runs": runs,
                    "score": aggregate.score_cell(side, runs, need)}

        clean = [self.run_(1, "pass"), self.run_(2, "pass")]
        fault = [self.run_(1, "fail", ["x"]), self.run_(2, "fail", ["x"])]
        (result,) = aggregate.score([row("clean", clean), row("fault", fault)])
        self.assertEqual((result["detection"], result["fault_only_failures"]), ("detected", ["x"]))
        (result,) = aggregate.score([row("clean", clean[:1]), row("fault", fault[:1])])
        self.assertEqual(result["detection"], "pending")
        (result,) = aggregate.score([row("clean", clean), row("fault", [self.run_(1, "pass"), self.run_(2, "pass")])])
        self.assertEqual(result["detection"], "not detected")


if __name__ == "__main__":
    unittest.main()
