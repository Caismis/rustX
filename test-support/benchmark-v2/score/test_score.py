import contextlib
import dataclasses
import hashlib
import json
import re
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

    def test_combined_arm_rejects_a_discovery_path_it_lacks(self):
        cell = cells.Cell("lock", ("root",), "combined", "discovery", "clean", 1)
        # The registered withholding plus a hunk for a path the tree lacks.
        patch = (cells.REGISTRATION / "ownership/lock.discovery.patch").read_bytes()
        patch += b"--- a/no/such/file.rs\n+++ b/no/such/file.rs\n@@ -1 +1 @@\n-a\n+b\n"
        drafts = lambda case, kind, arm="combined": ("drafts/x.patch", patch, ())  # noqa: E731
        with mock.patch.object(cells, "patch_bytes", drafts):
            with self.assertRaisesRegex(cells.Unavailable, "patch does not apply"):
                cells.build(cell)

    def test_fault_trees_carry_the_inventory_hash_of_the_sources_they_change(self):
        # pnpm build rejects a tree whose inventoried Web source differs from its local_sha256.
        cell = cells.Cell("deletion", ("web",), "combined", "discovery", "fault", 1)
        tree, inputs = cells.build(cell)
        changed = "web-console/src/app/resources/shared/McpPermissionDetail.tsx"
        source = aggregate.sp.check_output(["git", "cat-file", "blob", f"{tree}:{changed}"], cwd=cells.REPO)
        inventory = json.loads(cells.git("cat-file", "blob", f"{tree}:{cells.INVENTORY}", cwd=cells.REPO))
        (entry,) = [e for e in inventory["files"] if e["destination"] == changed]
        self.assertEqual(entry["local_sha256"], cells.sha256(source))
        self.assertEqual(inputs["source_inventory"], {changed: cells.sha256(source)})
        diff = cells.git("diff", "--numstat", cells.PORT, tree, "--", cells.INVENTORY, cwd=cells.REPO)
        self.assertEqual(diff, f"1\t1\t{cells.INVENTORY}")
        clean, inputs = cells.build(dataclasses.replace(cell, side="clean"))
        self.assertNotIn("source_inventory", inputs)

    def test_inventory_refresh_rejects_a_deleted_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            write(work / cells.INVENTORY, {"files": [{"destination": "web-console/a.ts", "local_sha256": "0" * 64}]})
            self.assertEqual(cells.refresh_inventory(work, {"web-console/b.ts"}), {})
            with self.assertRaisesRegex(cells.Unavailable, "a patch deletes it"):
                cells.refresh_inventory(work, {"web-console/a.ts"})
            (work / "web-console/a.ts").write_text("x")
            self.assertEqual(cells.refresh_inventory(work, {"web-console/a.ts"}), {"web-console/a.ts": cells.sha256(b"x")})
            self.assertEqual(json.loads((work / cells.INVENTORY).read_text())["files"][0]["local_sha256"], cells.sha256(b"x"))

    def test_withheld_tests_leave_no_registry_entry_that_requires_them(self):
        # The trace packaging step and the lifecycle witness check fail when a named test is absent.
        for case in cells.PATCHES.keys() | {p.name.split(".")[0] for p in (cells.HERE / "drafts").glob("*.discovery*.patch")}:
            for arm in cells.ARMS:
                cell = cells.Cell(case, ("root",), arm, "discovery", "clean", 1)
                try:
                    tree, inputs = cells.build(cell)
                except cells.Unavailable:
                    continue
                withheld = removed_functions((cells.REGISTRATION / inputs["discovery"]["path"]).read_text())
                for registry in REGISTRIES:
                    text = aggregate.sp.run(
                        ["git", "cat-file", "blob", f"{tree}:{registry}"], cwd=cells.REPO, capture_output=True, text=True
                    ).stdout
                    with self.subTest(case=case, arm=arm, registry=registry):
                        self.assertEqual([n for n in withheld if re.search(rf"\b{n}\b", text)], [])

    def test_repetitions_are_distinct_commits_of_one_tree(self):
        tree = cells.git("rev-parse", f"{cells.PORT}^{{tree}}", cwd=cells.REPO)
        first = cells.rep_commit(tree, "score/x", 1)
        second = cells.rep_commit(tree, "score/x", 2, first)
        self.assertEqual(first, cells.rep_commit(tree, "score/x", 1))
        self.assertNotEqual(first, second)
        for sha in (first, second):
            self.assertEqual(cells.git("rev-parse", f"{sha}^{{tree}}", cwd=cells.REPO), tree)


REGISTRIES = ("test-support/trace_cases.py", "test-support/verify_lifecycles.py")


def removed_functions(patch):
    """Rust functions a patch removes and does not add back."""
    found = {"-": set(), "+": set()}
    for line in patch.splitlines():
        if line[:1] in found and not line.startswith(("---", "+++")):
            found[line[0]] |= set(re.findall(r"\bfn\s+(\w+)", line))
    return sorted(found["-"] - found["+"])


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
            members(root, {"client": [("lib", "rustx_execution_client", "test watch::x ... ok\n"
                                       "test watch::y ... FAILED\ntest z ... ignored\n")]})
            vitest_report(root, [{"name": "/w/web-console/test/a.test.ts", "status": "failed",
                                  "assertionResults": [{"fullName": "t", "status": "failed"}]}])
            found = aggregate.evidence(root)
        client = "client/lib:rustx_execution_client"
        self.assertEqual(found["failed"], [f"{client}::watch::y", "vitest/test/a.test.ts > t"])
        self.assertIn(f"{client}::z", found["ignored"])
        self.assertEqual(found["problems"], [])

    def test_member_ids_carry_their_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            members(root, {"members": [("lib", "rustx_types", "test tests::same ... ok\n"),
                                       ("lib", "rustx_durable", "test tests::same ... FAILED\n")],
                           "supervisor": [("lib", "supervisor", None)], "client": [("lib", "client", None)]})
            found = aggregate.evidence(root)
        self.assertEqual(found["problems"], [])
        self.assertEqual(found["executed"], ["members/lib:rustx_durable::tests::same", "members/lib:rustx_types::tests::same"])
        self.assertEqual(found["failed"], ["members/lib:rustx_durable::tests::same"])
        self.assertEqual(aggregate.classify([], found, ("durable",), {})[0], "fail")

    def test_member_suites_need_every_receipt_binary(self):
        ok = "test a ... ok\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # The log ends without a failing binary, so the stop was not member_tests.py's fail-fast.
            members(root, {"members": [("lib", "x", ok), ("lib", "y", None)]})
            found = aggregate.evidence(root)
            self.assertIn("members: 1 of 2 binaries reported, first missing lib:y", found["problems"])
            self.assertEqual(aggregate.classify([], found, ("execution",), {})[0], "incomplete")
            # A failed step before the client suite leaves no client log.
            members(root, {"client": [("lib", "c", None)]})
            found = aggregate.evidence(root)
            self.assertIn("client: 0 of 1 binaries reported, first missing lib:c", found["problems"])
            self.assertEqual(aggregate.classify([], found, ("execution", "root"), {})[0], "infrastructure")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            members(root, {"members": [("lib", "x", ok)]})
            (root / "score-members/supervisor.log").write_text("running 1 test\n" + ok)
            found = aggregate.evidence(root)
            self.assertIn("supervisor: 0 of 1 binaries reported, first missing lib:supervisor", found["problems"])
            (root / "score-members/members-pack/manifest.json").unlink()
            # A failed check_test_lanes step uploads nothing the scorer can check against.
            found = aggregate.evidence(root)
        for owner in ("types", "execution", "durable"):
            status, flags = aggregate.classify([job("Workspace member tests", "failure")], found, (owner,), {})
            self.assertEqual(status, "infrastructure", owner)
            self.assertIn("no evidence for members", flags[0])

    def test_member_fail_fast_stop_is_a_failure(self):
        ok = "test a ... ok\n"
        unrun = {"supervisor": [("lib", "supervisor", None)], "client": [("lib", "client", None)]}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # member_tests.py stops at the first failing binary, and the later suite steps never run.
            members(root, {"members": [("lib", "x", "test a ... ok\ntest b ... FAILED\n"), ("lib", "y", None)], **unrun})
            found = aggregate.evidence(root)
            self.assertEqual(found["problems"], [])
            self.assertEqual(found["failed"], ["members/lib:x::b"])
            stopped = ["members/lib:y", "supervisor/lib:supervisor", "client/lib:client"]
            self.assertEqual(found["stopped_after_failure"], stopped)
            for owner in ("goal", "execution", "watch"):
                owners = {"goal": ("root", "durable"), "execution": ("root", "execution"), "watch": ("execution", "root")}[owner]
                status, flags = aggregate.classify([job("Workspace member tests", "failure")],
                                                   found | {"lanes": found["lanes"] + ["contracts", "boundaries"]}, owners, {})
                self.assertEqual((status, flags), ("fail", ["stopped_after_failure: " + ", ".join(stopped)]), owner)
            # A clean run in that state voids the clean control.
            run = {"rep": 1, "status": "fail", "failed": found["failed"]}
            self.assertEqual(aggregate.score_cell("clean", [run], 1)["verdict"], "clean failed")
            # The failing binary is the last of its suite: only the later suites are unrun.
            members(root, {"members": [("lib", "x", ok), ("lib", "y", "test c ... FAILED\n")], **unrun})
            found = aggregate.evidence(root)
            self.assertEqual((found["problems"], found["failed"]), ([], ["members/lib:y::c"]))
            self.assertEqual(found["stopped_after_failure"], ["supervisor/lib:supervisor", "client/lib:client"])
            # A later suite that ran after the stop contradicts the fail-fast stop.
            members(root, {"members": [("lib", "x", "test b ... FAILED\n"), ("lib", "y", None)],
                           "supervisor": [("lib", "supervisor", ok)], "client": [("lib", "client", None)]})
            found = aggregate.evidence(root)
            self.assertEqual(found["problems"], ["supervisor: ran after the member tests stopped at a failing binary"])
            self.assertEqual(aggregate.classify([], found, ("execution",), {})[0], "incomplete")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # A failure in the final client binary stops nothing.
            members(root, {"members": [("lib", "x", ok)], "client": [("lib", "c", "test d ... FAILED\n")]})
            found = aggregate.evidence(root)
            self.assertEqual((found["problems"], found["stopped_after_failure"]), ([], []))
            self.assertEqual(aggregate.classify([], found, ("execution",), {}), ("fail", []))

    def test_web_needs_vitest_and_every_browser_shard(self):
        test = {"fullName": "t", "status": "passed"}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            browser_inventory(root, ["s1@chromium", "s2@chromium"], 2)
            browser_shard(root, 1, ["s1@chromium"])
            browser_shard(root, 2, ["s2@chromium"])
            # Lint or typecheck failed before `vitest run` wrote its report.
            found = aggregate.evidence(root)
            self.assertEqual(aggregate.classify([job("Web client", "failure")], found, ("web",), {})[0], "infrastructure")
            vitest_report(root, [{"name": "/w/web-console/test/a.test.ts", "status": "passed", "assertionResults": [test]}])
            found = aggregate.evidence(root)
            self.assertEqual(aggregate.classify([], found, ("web",), {}), ("pass", []))
            vitest_report(root, [{"name": "/w/web-console/test/a.test.ts", "status": "passed", "assertionResults": [test]}], 2)
            found = aggregate.evidence(root)
            self.assertEqual(found["problems"], ["vitest: 1 results for 2 tests"])
            self.assertEqual(aggregate.classify([], found, ("web",), {})[0], "incomplete")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            vitest_report(root, [{"name": "/w/web-console/test/a.test.ts", "status": "passed", "assertionResults": [test]}])
            found = aggregate.evidence(root)
            self.assertEqual(aggregate.classify([], found, ("web",), {})[0], "infrastructure")
            browser_inventory(root, ["s1@chromium", "s2@chromium"], 2)
            browser_shard(root, 1, ["s1@chromium"])
            found = aggregate.evidence(root)
        self.assertEqual(found["problems"], ["browser: shard reports [1], expected [1, 2]",
                                             "browser: 1 inventory tests never reported, first browser/s2@chromium"])
        self.assertEqual(aggregate.classify([], found, ("web",), {})[0], "incomplete")


def members(root, suites):
    """Write member receipts, the pack manifest and logs. A None body is a binary that never ran."""
    base = root / "score-members"
    manifest = base / "members-pack/manifest.json"
    data = json.loads(manifest.read_text()) if manifest.exists() else {"suites": {}}
    for suite in ("members", "supervisor", "client"):
        if suite not in suites and suite in data["suites"]:
            continue
        binaries = suites.get(suite, [("lib", suite, "")])
        rows = [{"reason": "compiler-artifact", "executable": f"/w/target/debug/deps/{name}-0123456789abcdef",
                 "profile": {"test": True}, "target": {"kind": [kind], "name": name}} for kind, name, _ in binaries]
        receipt = "".join(json.dumps(r) + "\n" for r in rows + [{"reason": "build-finished", "success": True}])
        (base / f"{suite}.json").parent.mkdir(parents=True, exist_ok=True)
        (base / f"{suite}.json").write_text(receipt)
        data["suites"][suite] = {"receipt": hashlib.sha256(receipt.encode()).hexdigest()}
        log = ""
        for _, _, body in binaries:
            if body is None:
                break
            lines = body.splitlines()
            counts = [sum(f"... {s}" in line for line in lines) for s in ("ok", "FAILED", "ignored")]
            verdict = "FAILED" if counts[1] else "ok"
            log += (f"\nrunning {len(lines)} tests\n{body}\ntest result: {verdict}. {counts[0]} passed; "
                    f"{counts[1]} failed; {counts[2]} ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n")
            if counts[1]:
                break
        if log or body is not None:
            (base / f"{suite}.log").write_text(log)
        else:
            (base / f"{suite}.log").unlink(missing_ok=True)
    write(manifest, data)


def vitest_report(root, suites, total=None):
    count = sum(len(s["assertionResults"]) for s in suites)
    write(root / "score-vitest/vitest.json", {"numTotalTests": count if total is None else total, "testResults": suites})


def browser_inventory(root, ids, shards):
    write(root / "browser-inventory/browser-inventory.json", {
        "tests": [{"id": i} for i in ids], "shards": [[] for _ in range(shards)]})


def browser_shard(root, shard, ids):
    report = {"suites": [{"specs": [{"id": i.split("@")[0], "tests": [
        {"projectName": i.split("@")[1], "results": [{"status": "passed"}]}]} for i in ids]}]}
    write(root / f"browser-shard-{shard}/shard-report/report.json", report)
    write(root / f"browser-shard-{shard}/shard-report/identity.json", {"shard": shard, "total": 6})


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


class FakeGitHub:
    """Stands in for the GitHub API and `gh run download` of one or more runs."""

    WORKFLOW = "jobs:\n  build:\n    name: build\n"

    def __init__(self, runs, download_fails=False):
        self.runs, self.download_fails, self.downloads = runs, download_fails, []

    def api(self, path):
        if path.startswith(f"repos/{aggregate.REPO}/actions/runs?branch="):
            return {"workflow_runs": [{"id": i, "head_sha": r.get("sha", "sha")} for i, r in self.runs.items()]}
        run_id = int(path.split("/actions/runs/")[1].split("/")[0].split("?")[0])
        run = self.runs[run_id]
        if path.endswith("/jobs?per_page=100"):
            return {"jobs": [job("build", "success")]}
        if path.endswith("/artifacts?per_page=100"):
            return {"artifacts": [{"name": "rust-contracts-inventory", "expired": False},
                                  {"name": "rust-contracts-shard-0", "expired": False},
                                  {"name": "rust-contracts-shard-1", "expired": False}]}
        return {"status": run["status"], "run_attempt": run.get("attempt", 1), "html_url": "u", "head_sha": "sha",
                "run_started_at": "2026-12-30T00:00:00Z", "updated_at": "2026-12-30T00:01:00Z"}

    def run(self, args, **kwargs):
        self.downloads.append(args)
        out = Path(args[args.index("-D") + 1])
        Evidence.artifacts(None, out, {"a": "ok", "b": "ok"})
        if self.download_fails:
            return aggregate.sp.CompletedProcess(args, 1, stderr="connection reset")
        return aggregate.sp.CompletedProcess(args, 0, stderr="")

    @contextlib.contextmanager
    def active(self):
        with mock.patch.object(aggregate, "api", self.api), \
                mock.patch.object(aggregate.sp, "run", self.run), \
                mock.patch.object(aggregate.sp, "check_output", lambda *a, **k: self.WORKFLOW):
            yield


class Fetch(unittest.TestCase):
    def test_running_runs_download_nothing(self):
        github = FakeGitHub({7: {"status": "in_progress"}})
        with tempfile.TemporaryDirectory() as tmp, github.active():
            result = aggregate.fetch(7, "tree", (), Path(tmp))
            self.assertEqual(list(Path(tmp).iterdir()), [])
        self.assertEqual((result["status"], github.downloads), ("running", []))

    def test_failed_download_is_not_cached(self):
        github = FakeGitHub({7: {"status": "completed"}}, download_fails=True)
        with tempfile.TemporaryDirectory() as tmp, github.active():
            work = Path(tmp)
            failed = aggregate.fetch(7, "tree", (), work)
            self.assertEqual(list(work.iterdir()), [])
            github.download_fails = False
            passed = aggregate.fetch(7, "tree", (), work)
            again = aggregate.fetch(7, "tree", (), work)
            self.assertTrue((work / "7/.complete").exists())
        self.assertEqual(failed["status"], "infrastructure")
        self.assertIn("artifact download failed: connection reset", failed["flags"][0])
        self.assertEqual((passed["status"], again["status"], len(github.downloads)), ("pass", "pass", 2))

    def test_equal_vitest_names_in_one_file_are_numbered(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            test = {"fullName": "t", "status": "passed"}
            vitest_report(root, [{"name": "/w/web-console/test/a.test.ts", "status": "passed",
                                  "assertionResults": [test, test]}], 2)
            _, results, problems = aggregate.vitest(root)
            self.assertEqual(sorted(results), ["vitest/test/a.test.ts > t", "vitest/test/a.test.ts > t #2"])
            self.assertEqual(problems, [])

    def test_rerun_is_flagged(self):
        github = FakeGitHub({7: {"status": "completed", "attempt": 2}})
        with tempfile.TemporaryDirectory() as tmp, github.active():
            result = aggregate.fetch(7, "tree", (), Path(tmp))
        self.assertEqual((result["status"], result["flags"]), ("ambiguous", ["pass on attempt 2"]))

    def test_second_run_of_a_commit_is_flagged(self):
        github = FakeGitHub({7: {"status": "completed"}, 9: {"status": "completed"}})
        cell = {"case": "lock", "owners": [], "arm": "base", "mode": "discovery", "side": "clean", "rep": 1,
                "key": "k", "branch": "score/k", "tree": "tree", "status": "planned"}
        with tempfile.TemporaryDirectory() as tmp, github.active(), \
                mock.patch.object(cells, "rep_commit", lambda *a: "sha"):
            work = Path(tmp)
            (work / "m.json").write_text(json.dumps({"cells": [cell]}))
            argv = ["aggregate.py", str(work / "m.json"), "--reps", "1", "--work", str(work / "w"), "--out", str(work / "o.json")]
            with mock.patch.object(sys, "argv", argv), mock.patch("builtins.print"):
                aggregate.main()
            run = json.loads((work / "o.json").read_text())["runs"]["k"]
        self.assertEqual((run["run"], run["status"]), (9, "ambiguous"))
        self.assertEqual(run["flags"], ["pass on other runs of this commit: [7]"])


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

    def test_fault_only_failures_are_listed_with_the_case_note(self):
        clean = [self.run_(1, "pass"), self.run_(2, "fail", ["c"])]
        fault = [self.run_(1, "fail", ["c", "x"]), self.run_(2, "fail", ["y"])]
        rows = [{"case": "watch", "arm": "base", "mode": "discovery", "side": side, "runs": runs,
                 "score": aggregate.score_cell(side, runs)} for side, runs in (("clean", clean), ("fault", fault))]
        (result,) = aggregate.score(rows)
        self.assertEqual((result["detection"], result["fault_only_failures"]), ("not detected", ["x", "y"]))
        self.assertIn("17d5a2e6e", result["fault_note"])
        text = aggregate.summary({"runs": {}, "scores": [result]})
        self.assertIn("- watch base discovery: `x`, `y`. Note: the fault also reverts 17d5a2e6e", text)


if __name__ == "__main__":
    unittest.main()
