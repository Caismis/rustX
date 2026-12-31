import json
import os
import pathlib
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import verification as v

WORKFLOW = pathlib.Path(__file__).resolve().parents[1] / "workflows" / "ci.yml"
ROOT = WORKFLOW.parents[2]


def modified(*paths):
    return [{"path": path, "status": "modified"} for path in paths]


def passing(planned):
    results = {job: "success" if selected else "skipped" for job, selected in planned["run"].items()}
    return {**results, "notifications": "success"}


class Globs(unittest.TestCase):
    def test_double_star_spans_directories_and_single_star_one_segment(self):
        self.assertTrue(v.matches("web-console/src/a/b/c.css", ["web-console/src/**.css"]))
        self.assertTrue(v.matches("web-console/test/e2e/a.spec.ts-snapshots/x/y.png", ["web-console/test/e2e/*.spec.ts-snapshots/**"]))
        self.assertFalse(v.matches("web-console/test/e2e/sub/a.spec.ts", ["web-console/test/e2e/*.spec.ts"]))
        self.assertFalse(v.matches("web-console/src/locale/dictionaries/x/y.ts", ["web-console/src/locale/dictionaries/*.ts"]))
        self.assertTrue(v.matches("README.md", ["*.md"]))
        self.assertFalse(v.matches("examples/AGENTS.md", ["*.md"]))


class Classification(unittest.TestCase):
    def test_runtime_ci_test_infrastructure_and_unknown_paths_are_high_risk(self):
        for path in [
            "src/runtime/agent_loop.rs",
            "src/durable/sqlite.rs",
            "tests/support/app_server_driver.rs",
            ".github/workflows/ci.yml",
            ".github/scripts/verification.py",
            "examples/check_test_lanes.rs",
            "examples/local-runtime/AGENTS.md",
            "protocol/app-server/schema.json",
            "test-support/fake-provider/server.py",
            "web-console/host/product-host.ts",
            "web-console/src/client/app-server.ts",
            "web-console/test/e2e/dogfood-server.ts",
            "web-console/scripts/browser-artifact.ts",
            "web-console/playwright.config.ts",
            "tui/src/protocol/decoder.ts",
            "dev/src/process.ts",
            "web-console/src/workspaces/authority.ts",
            "web-console/src/workspaces/session-admission.ts",
            "web-console/src/connection/controller.ts",
            "web-console/src/app/agent/AgentComposer.tsx",
            "web-console/src/locale/controller.ts",
            "web-console/test/fixture.ts",
            "web-console/test/setup.ts",
            "tui/src/commands/dispatcher.ts",
            "tui/src/presentation/state.ts",
            "tui/src/ui/app.ts",
            "tui/test/support.ts",
            "Cargo.lock",
            "an/unknown/path.txt",
            "Makefile",
        ]:
            with self.subTest(path=path):
                self.assertEqual(v.risk_of(path), "high")

    def test_presentation_documentation_and_leaf_tests_are_low_risk(self):
        for path in [
            "README.md",
            "docs/architecture.md",
            "tests/README.md",
            "web-console/CHAT.md",
            "web-console/src/presentation/agent/Message.tsx",
            "web-console/src/locale/dictionaries/agent.ts",
            "web-console/src/app/agent/AgentComposer.module.css",
            "web-console/test/model-retry.test.tsx",
            "web-console/test/e2e/chat.spec.ts",
            "web-console/test/e2e/agent.spec.ts-snapshots/settled.png",
            "tui/test/deliveries.test.ts",
        ]:
            with self.subTest(path=path):
                self.assertEqual(v.risk_of(path), "low")

    def test_one_high_risk_path_makes_the_change_high_risk(self):
        classified = v.classify(modified("web-console/src/presentation/a.tsx", "src/lib.rs"))
        self.assertEqual(classified["risk"], "high")
        self.assertEqual(classified["reasons"], ["src/lib.rs: high risk"])
        self.assertEqual(classified["surfaces"], ["rust", "web"])

    def test_unknown_paths_and_an_unreadable_diff_select_every_surface(self):
        for changes in (modified("an/unknown/path.txt"), []):
            with self.subTest(changes=changes):
                classified = v.classify(changes)
                self.assertEqual(classified["risk"], "high")
                self.assertEqual(classified["surfaces"], sorted(v.SURFACES))

    def test_contract_documentation_selects_only_the_documentation_contracts(self):
        for path in ("README.md", "docs/a.md", "web-console/CHAT.md", "tui/README.md"):
            with self.subTest(path=path):
                self.assertEqual(v.classify(modified(path)), {"risk": "low", "surfaces": ["documentation"], "reasons": []})
                planned = v.plan("pull_request", modified(path))
                self.assertEqual({job for job, selected in planned["run"].items() if selected}, {"documentation-contracts"})
    def test_documentation_no_contract_reads_selects_no_suite(self):
        for path in ("tests/README.md", "LICENSE"):
            with self.subTest(path=path):
                self.assertEqual(v.classify(modified(path)), {"risk": "low", "surfaces": [], "reasons": []})


def listed(pages):
    """Serve `pages` (page number -> GitHub file entries) as the pull request
    files API for the duration of a test."""
    original = v.github
    v.github = lambda path: pages.get(int(path.rsplit("=", 1)[1]), [])
    return original


class Listing(unittest.TestCase):
    def tearDown(self):
        v.github = self.original

    def test_a_possibly_truncated_file_listing_is_unreadable(self):
        pages = {1: [{"filename": f"web-console/src/presentation/f{index}.tsx", "status": "modified"} for index in range(100)]}
        self.original = listed(pages)
        self.assertEqual(len(v.changed_files(1)), 100)
        for page in range(2, 31):
            pages[page] = pages[1]
        self.assertEqual(v.changed_files(1), [])

    def test_status_and_both_names_of_a_rename_survive_the_listing(self):
        self.original = listed({1: [
            {"filename": "web-console/test/e2e/chat.spec.ts", "status": "modified"},
            {"filename": "web-console/test/e2e/talk.spec.ts", "status": "renamed",
             "previous_filename": "web-console/test/e2e/conversation.spec.ts"},
            {"filename": "tui/test/deliveries.test.ts", "status": "removed"},
        ]})
        self.assertEqual(v.changed_files(1), [
            {"path": "web-console/test/e2e/chat.spec.ts", "status": "modified"},
            {"path": "web-console/test/e2e/talk.spec.ts", "status": "renamed",
             "previous": "web-console/test/e2e/conversation.spec.ts"},
            {"path": "tui/test/deliveries.test.ts", "status": "removed"},
        ])

    def test_pagination_stops_at_the_api_limit(self):
        self.original = v.github
        pages = []

        def page(path):
            pages.append(path)
            return [{"filename": f"docs/{len(pages)}-{i}.md", "status": "modified"} for i in range(100)]

        v.github = page
        self.assertEqual(v.changed_files(1), [])
        self.assertEqual(len(pages), 30)

    def test_api_errors_abort_planning(self):
        self.original = v.github

        def offline(path):
            raise OSError(path)

        v.github = offline
        with self.assertRaises(OSError):
            v.changed_files(1)

    def test_an_entry_without_a_path_makes_the_listing_unreadable(self):
        self.original = listed({1: [{"filename": "README.md", "status": "modified"}, {"status": "removed"}]})
        self.assertEqual(v.changed_files(1), [])


class ChangeStatus(unittest.TestCase):
    """Removing or renaming a test cannot merge on FAST, which runs only the
    tests that still exist."""

    def planned(self, *changes):
        return v.plan("pull_request", list(changes))

    def test_editing_or_adding_a_leaf_browser_spec_stays_low_risk(self):
        for status in ("modified", "added"):
            with self.subTest(status=status):
                planned = self.planned({"path": "web-console/test/e2e/chat.spec.ts", "status": status})
                self.assertEqual(planned["risk"], "low")
                self.assertEqual(planned["browser"]["specs"], ["chat.spec.ts"])

    def test_removing_a_browser_spec_is_high_risk_and_selects_nothing_absent(self):
        planned = self.planned({"path": "web-console/test/e2e/chat.spec.ts", "status": "removed"})
        self.assertEqual(planned["risk"], "high")
        self.assertIn("web-console/test/e2e/chat.spec.ts: test removed", planned["reasons"][0])
        self.assertEqual(planned["browser"]["specs"], [])
        self.assertEqual(planned["profile"], "full")

    def test_renaming_a_browser_spec_is_high_risk_and_keeps_both_names(self):
        planned = self.planned({"path": "web-console/test/e2e/talk.spec.ts", "status": "renamed",
                                "previous": "web-console/test/e2e/chat.spec.ts"})
        self.assertEqual(planned["risk"], "high")
        self.assertEqual(planned["reasons"], ["web-console/test/e2e/talk.spec.ts: test renamed from "
                                              "web-console/test/e2e/chat.spec.ts; removing or renaming a test can drop mandatory coverage"])
        self.assertEqual(v.paths_of([{"path": "a/x.spec.ts", "status": "renamed", "previous": "a/y.spec.ts"}]),
                         ["a/x.spec.ts", "a/y.spec.ts"])
        self.assertEqual(planned["browser"]["specs"], [])

    def test_renaming_a_test_into_or_out_of_the_allowlist_is_high_risk(self):
        for path, previous in (("web-console/test/support/chat.ts", "web-console/test/e2e/chat.spec.ts"),
                               ("web-console/test/e2e/chat.spec.ts", "web-console/test/fixture.ts")):
            with self.subTest(path=path):
                self.assertEqual(self.planned({"path": path, "status": "renamed", "previous": previous})["risk"], "high")

    def test_removing_a_screenshot_reference_is_high_risk(self):
        planned = self.planned({"path": "web-console/test/e2e/agent.spec.ts-snapshots/settled.png", "status": "removed"})
        self.assertEqual(planned["risk"], "high")
        self.assertIn("test removed", planned["reasons"][0])

    def test_removing_a_leaf_unit_test_is_high_risk(self):
        for path in ("web-console/test/model-retry.test.tsx", "web-console/test/locale.test.ts", "tui/test/deliveries.test.ts"):
            with self.subTest(path=path):
                planned = self.planned({"path": path, "status": "removed"})
                self.assertEqual(planned["risk"], "high")
                self.assertEqual(planned["profile"], "full")

    def test_removing_documentation_or_presentation_stays_low_risk(self):
        for path in ("docs/old.md", "web-console/src/presentation/agent/Old.tsx"):
            with self.subTest(path=path):
                self.assertEqual(self.planned({"path": path, "status": "removed"})["risk"], "low")

    def test_unknown_or_missing_statuses_fail_closed(self):
        for status in ("archived", None, ""):
            with self.subTest(status=status):
                planned = self.planned({"path": "README.md", "status": status})
                self.assertEqual(planned["risk"], "high")
                self.assertEqual(planned["reasons"], [f"README.md: unknown change status {status!r}"])

    def test_a_rename_without_its_original_path_fails_closed(self):
        planned = self.planned({"path": "docs/a.md", "status": "renamed"})
        self.assertEqual(planned["reasons"], ["docs/a.md: renamed without its original path"])


class Planning(unittest.TestCase):
    def test_event_ignores_labels_author_and_draft_and_checks_count(self):
        pull = {"number": 1, "head": {"sha": "abc"}, "base": {"sha": "def", "ref": "main"},
                "user": {"login": "bot"}, "labels": [{"name": "full-verification"}], "draft": True}
        files = [{"filename": "README.md", "status": "modified"}]
        for count, expected in ((1, "fast"), (2, "full")):
            with patch.object(v, "github", side_effect=[pull, files, pull]):
                planned = v.pull_plan(dict(pull, changed_files=count))
                self.assertEqual(planned["profile"], expected)
                self.assertEqual(planned["comparison"], v.comparison(pull))

    def test_same_head_retarget_with_equal_counts_invalidates_plan_and_gate(self):
        pull = {"number": 1, "head": {"sha": "abc"}, "base": {"sha": "def", "ref": "main"},
                "changed_files": 1}
        target = dict(pull, base={"sha": "123", "ref": "release"})
        docs = [{"filename": "README.md", "status": "modified"}]
        rust = [{"filename": "src/lib.rs", "status": "modified"}]
        with patch.object(v, "github", side_effect=[pull, docs, pull]):
            planned = v.pull_plan(pull)
        self.assertEqual(planned["profile"], "fast")
        for responses in ([target], [pull, rust, target]):
            with patch.object(v, "github", side_effect=responses), self.assertRaisesRegex(SystemExit, "superseded"):
                v.pull_plan(pull)
        with patch.object(v, "github", return_value=target), self.assertRaisesRegex(SystemExit, "superseded"):
            v.check_comparison(planned, pull)
        with self.assertRaisesRegex(SystemExit, "different PR comparison"):
            v.check_comparison(planned, target)
        with patch.object(v, "github", side_effect=[target, rust, target]):
            self.assertEqual(v.pull_plan(target)["profile"], "full")

    def test_same_branch_new_base_tip_requires_a_fresh_pr_head(self):
        pull = {"number": 1, "head": {"sha": "abc"}, "base": {"sha": "def", "ref": "main"}}
        advanced = dict(pull, base={"sha": "123", "ref": "main"})
        planned = dict(v.plan("pull_request", modified("README.md")), comparison=v.comparison(pull))
        with patch.object(v, "github", return_value=advanced):
            with self.assertRaisesRegex(SystemExit, "Update the PR branch"):
                v.pull_plan(pull)
            with self.assertRaisesRegex(SystemExit, "Rerunning this workflow keeps the old merge candidate"):
                v.check_comparison(planned, pull)

    def test_main_schedule_and_dispatch_run_full(self):
        for event in ("push", "schedule", "workflow_dispatch"):
            with self.subTest(event=event):
                planned = v.plan(event, [])
                self.assertEqual(planned["profile"], "full")
                self.assertTrue(all(planned["run"][job] for job in v.FULL_JOBS))
                # macOS lanes are suspended: never selected in any profile.
                self.assertFalse(planned["run"]["rust-platform-boundaries"])
                self.assertFalse(planned["run"]["rust-platform-core"])

    def test_risk_alone_selects_the_profile(self):
        for path in ("src/lib.rs", "Cargo.lock", ".github/workflows/ci.yml", "protocol/foo", "unknown"):
            self.assertEqual(v.plan("pull_request", modified("README.md", path))["profile"], "full")
        for path in ("tui/test/foo.test.ts", "web-console/test/foo.test.ts", "web-console/src/foo.css",
                     "web-console/src/locale/dictionaries/en.ts"):
            for status in ("modified", "added"):
                planned = v.plan("pull_request", [{"path": path, "status": status}])
                self.assertEqual(planned["profile"], "fast")
                self.assertTrue(planned["run"]["tui" if path.startswith("tui") else "web-client"])

    def test_incomplete_metadata_runs_everything(self):
        for changes in ([], [None], [{}], [{"path": "", "status": "added"}],
                        [{"path": "README.md", "status": "copied", "previous": 3}],
                        [{"path": "README.md", "status": "unknown"}]):
            self.assertEqual(v.plan("pull_request", changes)["run"], v.plan("push", [])["run"])
        copied = {"path": "README.md", "status": "copied", "previous": "web-console/package.json"}
        self.assertTrue(v.plan("pull_request", [copied])["run"]["native-step"])

    def test_fast_selects_the_affected_surfaces_only(self):
        run = v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))["run"]
        self.assertEqual({job for job, selected in run.items() if selected},
                         {"browser-prepare", "web-client", "browser-shard", "browser-report"})
        self.assertEqual(v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))["risk"], "low")
        run = v.plan("pull_request", modified("src/lib.rs"))["run"]
        self.assertTrue(run["rust-contracts"] and run["web-client"])
        self.assertFalse(run["rust-platform-core"])
        self.assertFalse(run["rust-platform-boundaries"])
        self.assertFalse(run["desktop-macos"])
        self.assertEqual(v.classify(modified("crates/confined-fs/src/lib.rs"))["surfaces"], ["rust"])
        run = v.plan("pull_request", modified("crates/execution-client/src/main.rs"))["run"]
        self.assertTrue(run["rust-contracts"])
        for path in ("crates/process-supervisor/src/interactive_supervisor.rs", "crates/process-supervisor/src/supervised_unit.rs"):
            with self.subTest(path=path):
                # Suspended: no change selects the macOS jobs for now.
                self.assertFalse(v.plan("pull_request", modified(path))["run"]["desktop-macos"])
        run = v.plan("pull_request", modified("README.md"))["run"]
        self.assertEqual({job for job, selected in run.items() if selected}, {"documentation-contracts"})
        run = v.plan("pull_request", modified("tests/README.md"))["run"]
        self.assertFalse(any(run.values()))


class NativeStep(unittest.TestCase):
    def test_native_step_coverage_is_required_on_changes_to_its_boundaries(self):
        for path in ("web-console/host/step-native/main.cpp", "web-console/host/workspace-preview.ts",
                     "web-console/host/workbench.ts", "web-console/host/workspace-fs/binding.gyp",
                     "web-console/host/workspace-fs/workspace_fs.c",
                     "web-console/src/app/components/documents/geometry/viewport.ts",
                     "web-console/test/e2e/native-step.spec.ts", ".github/workflows/ci.yml",
                     "web-console/package.json", "web-console/pnpm-lock.yaml", "tui/pnpm-lock.yaml",
                     "web-console/scripts/browser-artifact.ts", "web-console/test/workbench.vite.config.ts"):
            run = v.plan("pull_request", modified(path))["run"]
            self.assertTrue(run["native-step"] and run["browser-prepare"], path)
        self.assertFalse(v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))["run"]["native-step"])


class BrowserSelection(unittest.TestCase):
    def test_full_runs_the_complete_inventory_in_six_shards(self):
        self.assertEqual(v.plan("push", [])["browser"],
                         {"selection": "full", "shards": [1, 2, 3, 4, 5, 6], "specs": [], "presentation": False})

    def test_fast_is_one_shard_of_smoke_and_changed_specs(self):
        browser = v.plan("pull_request", modified("web-console/test/e2e/chat.spec.ts", "README.md"))["browser"]
        self.assertEqual(browser, {"selection": "fast", "shards": [1], "specs": ["chat.spec.ts"], "presentation": False})

    def test_a_changed_screenshot_reference_selects_its_spec(self):
        browser = v.plan("pull_request", modified("web-console/test/e2e/agent.spec.ts-snapshots/a.png"))["browser"]
        self.assertEqual(browser["specs"], ["agent.spec.ts"])

    def test_a_low_risk_presentation_change_runs_the_browser_and_its_screenshot_specs(self):
        planned = v.plan("pull_request", modified("web-console/src/presentation/agent/Message.tsx"))
        self.assertEqual(planned["risk"], "low")
        self.assertTrue(planned["run"]["browser-shard"] and planned["run"]["browser-report"])
        self.assertTrue(planned["browser"]["presentation"])
        self.assertEqual(planned["browser"]["shards"], [1, 2])

    def test_high_risk_and_unreadable_changes_run_the_full_inventory(self):
        for changes in ([], modified("web-console/src/connection/controller.ts"), modified("src/lib.rs")):
            self.assertEqual(v.plan("pull_request", changes)["browser"], v.plan("push", [])["browser"])


class Gate(unittest.TestCase):
    def test_a_low_risk_fast_run_on_the_current_head_passes(self):
        planned = v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))
        self.assertEqual(v.gate(planned, passing(planned), "abc", "abc"), [])

    def test_a_high_risk_change_verified_only_by_fast_fails_closed(self):
        planned = v.plan("pull_request", modified("src/runtime/agent_loop.rs"))
        planned.update(profile="fast", browser=v.browser_selection("fast", []), run=v.selected_jobs("fast", planned["surfaces"], False))
        self.assertIn("high-risk change verified only by FAST", v.gate(planned, passing(planned), "abc", "abc")[0])

    def test_missing_or_invalid_plan_fails(self):
        planned = v.plan("push", [])
        for invalid in (None, {}, dict(planned, run={}), dict(planned, profile="invalid")):
            self.assertEqual(v.gate(invalid, {}, None, None), ["missing or invalid verification plan"])

    def test_a_high_risk_change_passes_with_every_full_job(self):
        planned = v.plan("pull_request", modified("src/lib.rs"))
        self.assertEqual(v.gate(planned, passing(planned), "abc", "abc"), [])

    def test_full_success_for_a_previous_head_does_not_verify_the_current_one(self):
        planned = v.plan("pull_request", modified("src/lib.rs"))
        self.assertEqual(v.gate(planned, passing(planned), "old", "new"),
                         ["this run verified old, but the pull request head is now new: superseded"])

    def test_a_tested_merge_commit_must_join_the_event_base_and_head(self):
        planned = v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))
        good = {"merge": "m", "parents": ["base", "abc"], "base": "base"}
        self.assertEqual(v.gate(planned, passing(planned), "abc", "abc", good), [])
        stale = {"merge": "m", "parents": ["base", "older"], "base": "base"}
        self.assertEqual(v.gate(planned, passing(planned), "abc", "abc", stale),
                         ["the tested merge commit m joins ['base', 'older'], not base base and head abc"])

    def test_a_github_stacked_merge_commit_requires_base_tree_not_mere_ancestry(self):
        planned = v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))
        stacked = {"merge": "m", "parents": ["stack-merge", "abc"], "base": "base"}
        self.assertEqual(
            v.gate(planned, passing(planned), "abc", "abc", stacked,
                   same_tree=lambda left, right: (left, right) == ("base", "stack-merge"),
                   merge_tree_fn=lambda left, right: "merged-tree" if (left, right) == ("base", "abc") else None,
                   tree_of=lambda commit: "merged-tree" if commit == "m" else None),
            [],
        )
        self.assertEqual(
            v.gate(planned, passing(planned), "abc", "abc", stacked,
                   same_tree=lambda left, right: False,
                   merge_tree_fn=lambda left, right: "merged-tree",
                   tree_of=lambda commit: "merged-tree"),
            ["the tested merge commit m joins ['stack-merge', 'abc'], not base base and head abc"],
        )
        wrong_head = {"merge": "m", "parents": ["stack-merge", "other"], "base": "base"}
        self.assertEqual(
            v.gate(planned, passing(planned), "abc", "abc", wrong_head,
                   same_tree=lambda left, right: True,
                   merge_tree_fn=lambda left, right: "merged-tree",
                   tree_of=lambda commit: "merged-tree"),
            ["the tested merge commit m joins ['stack-merge', 'other'], not base base and head abc"],
        )
        self.assertEqual(
            v.gate(planned, passing(planned), "abc", "abc", stacked,
                   same_tree=lambda left, right: True,
                   merge_tree_fn=lambda left, right: "expected-tree",
                   tree_of=lambda commit: "actual-tree"),
            ["the tested merge commit m joins ['stack-merge', 'abc'], not base base and head abc"],
        )

    def test_a_superseded_fast_run_is_not_current_verification(self):
        planned = v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))
        self.assertIn("superseded", v.gate(planned, passing(planned), "old", "new")[0])

    def test_an_extracted_crate_change_selects_the_rust_surface(self):
        planned = v.plan("pull_request", modified("crates/rustx-durable/src/lib.rs"))
        self.assertIn("rust", planned["surfaces"])
        self.assertTrue(planned["run"]["rust-contracts"])

    def test_full_without_a_selected_lane_fails(self):
        planned = v.plan("push", [])
        for job in v.FULL_JOBS:
            for result in ("skipped", "cancelled", "failure", None):
                with self.subTest(job=job, result=result):
                    results = passing(planned)
                    if result is None:
                        del results[job]
                    else:
                        results[job] = result
                    self.assertEqual(v.gate(planned, results, None, None),
                                     [f"{job}: selected for FULL but {result or 'missing'}"])

    def test_a_suspended_macos_lane_running_anyway_fails(self):
        planned = v.plan("pull_request", modified("src/runtime/process_runner.rs"))
        results = {**passing(planned), "rust-platform-core": "success"}
        self.assertEqual(v.gate(planned, results, "abc", "abc"),
                         ["rust-platform-core: not selected for FULL but success"])

    def test_a_job_that_ran_without_being_selected_fails(self):
        planned = v.plan("pull_request", modified("web-console/src/presentation/a.tsx"))
        results = {**passing(planned), "rust-contracts": "success"}
        self.assertEqual(v.gate(planned, results, "abc", "abc"),
                         ["rust-contracts: not selected for FAST but success"])


class Workflow(unittest.TestCase):
    """ci.yml selects each gated job exactly as `selected_jobs` names it."""

    def jobs(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        body = text[text.index("\njobs:\n"):]
        found = {}
        for match in re.finditer(r"^  ([a-z0-9-]+):\n((?:    .*\n|\s*\n)*)", body, re.M):
            found[match.group(1)] = match.group(2)
        return found

    def test_formal_changes_require_models_and_witnesses(self):
        for path in (".agents/skills/verify-settings-reset/model/SettingsReset.tla",
                     ".agents/skills/verify-agent-loop/model/AgentLoop.lean",
                     "docs/fleet/verification/FleetLanes.tla", "docs/fleet/verification/check.sh",
                     "test-support/verify_lifecycles.py", "web-console/src/app/settings/forms/bridge.tsx"):
            with self.subTest(path=path):
                run = v.plan("pull_request", modified(path))["run"]
                for job in ("formal-verification", "native-conformance",
                            "native-schedules", "rust-contracts-report", "rust-boundaries-report", "web-client"):
                    self.assertTrue(run[job], job)
        jobs = self.jobs()
        self.assertIn("test-support/verify_lifecycles.py --formal-only", jobs["formal-verification"])
        self.assertIn("test-support/verify_lifecycles.py --inventories", jobs["rust-boundaries-report"])
        self.assertIn("test-support/verify_lifecycles.py --member-results", jobs["rust-contracts-post"])
        self.assertIn("docs/fleet/verification/check.sh", jobs["formal-verification"])
        self.assertIn('test-support/verify_loom.py', jobs['native-schedules'])
        self.assertIn('test-support/verify_traces.py --prepared', jobs['native-conformance'])

    def test_verus_runs_only_on_manual_dispatch(self):
        planned = v.plan("pull_request", modified("test-support/verify_verus.sh"))
        self.assertNotIn("production-proofs", planned["run"])
        self.assertEqual(v.gate(planned, passing(planned), "abc", "abc"), [])
        ci = WORKFLOW.read_text(encoding="utf-8")
        self.assertNotIn("production-proofs", ci)
        self.assertNotIn("verify_verus.sh", ci)

        workflow = WORKFLOW.with_name("verus.yml").read_text(encoding="utf-8")
        header, job = workflow.split("\njobs:\n")
        self.assertEqual(header.split("\non:\n")[1].strip(),
                         "workflow_dispatch:\n\npermissions:\n  contents: read")
        self.assertNotIn("needs:", job)
        self.assertIn("uses: ./.github/actions/libclang", job)
        self.assertIn("hashFiles('.github/workflows/verus.yml', 'test-support/verify_verus.sh'", job)
        self.assertIn("!target/verus/debug/build/rustx*", job)
        self.assertIn("run: bash test-support/verify_verus.sh", job)

    def test_native_consumers_share_the_root_build_and_do_not_wait_for_shards(self):
        jobs = self.jobs()
        producers = {'root': 'rust-contracts', 'member': 'rust-member-build'}
        for role, producer in producers.items():
            self.assertIn(f'test-support/trace_artifacts.py {role} ', jobs[producer])
            self.assertIn(f'name: trace-harness-{role}', jobs[producer])
        for consumer in ('native-conformance', 'rust-contracts-post'):
            self.assertIn('needs: [plan, rust-contracts, rust-member-build]', jobs[consumer])
        for lane in ('contracts', 'boundaries'):
            job = jobs[f'rust-{lane}-shard']
            self.assertIn('needs: [plan, rust-contracts, rust-member-build]', job)
            self.assertIn('test-support/native_companions.py', job)
            self.assertIn(f'name: rust-{lane}-prepared', job)
            self.assertIn(f'--spec test-support/rust-lanes/{lane}.json', job)
        self.assertIn('name: trace-harness-helpers', jobs['rust-member-build'])
        self.assertIn('member_tests.py pack', jobs['rust-member-build'])
        self.assertNotIn('member_tests.py --', jobs['rust-member-build'])
        self.assertIn('name: rust-members-prepared', jobs['rust-contracts-post'])
        self.assertEqual(jobs['rust-contracts-post'].count('member_tests.py --'), 3)
        self.assertIn('cargo test --doc --workspace --all-features --locked', jobs['rust-docs'])
        self.assertEqual(jobs['rust-contracts'].count('record_cargo_tests.py --'), 1)
        self.assertIn('inventory --cargo-json "$RUNNER_TEMP/root-artifacts.json"', jobs['rust-contracts'])

    def test_the_root_lane_check_runs_after_the_shards_start_and_gates_the_verdict(self):
        jobs = self.jobs()
        producer, consumer = jobs['rust-contracts'], jobs['rust-contracts-post']
        self.assertNotIn('--job rust-contracts-shard', producer)
        self.assertNotIn('cargo run', producer)
        self.assertIn('cargo build --profile test --all-features --locked --example check_test_lanes', producer)
        checker = re.search(r'name: linux-lane-checker\n\s+path: \|\n(.*?)\n\s+retention', producer, re.S).group(1)
        self.assertEqual([line.strip() for line in checker.splitlines()],
                         ['${{ runner.temp }}/check_test_lanes', '${{ runner.temp }}/root-artifacts.json'])
        self.assertIn('RUSTX_PREPARED_JSON_OUT: ${{ runner.temp }}/root-artifacts.json', producer)
        self.assertIn('needs: [plan, rust-contracts, rust-member-build]', consumer)
        steps = consumer.split('\n      - ')
        index = {name: next(i for i, step in enumerate(steps) if name in step) for name in (
            'name: linux-lane-checker', 'name: rust-contracts-prepared', 'name: rust-boundaries-prepared',
            'Restore both lanes', '--job rust-contracts-shard --job rust-boundaries-shard')}
        self.assertEqual(sorted(index.values()), list(index.values()))
        self.assertIn('tar -C . -xf "$RUNNER_TEMP/$lane-prepared.tar.zst"', steps[index['Restore both lanes']])
        self.assertEqual(steps[index['--job rust-contracts-shard --job rust-boundaries-shard']].strip(),
                         'name: Check both lanes against the shared build\n        run: >-\n'
                         '          "$RUNNER_TEMP/check_test_lanes" --job rust-contracts-shard'
                         ' --job rust-boundaries-shard --receipt "$RUNNER_TEMP/root-artifacts.json"')
        self.assertNotIn('continue-on-error', consumer)
        for changes in ([], modified("src/lib.rs")):
            planned = v.plan("pull_request", changes)
            if planned["run"]["rust-contracts-shard"]:
                self.assertTrue(planned["run"]["rust-contracts-post"])
        planned = v.plan("push", [])
        self.assertIn('rust-contracts-post', jobs['verification'])
        results = passing(planned)
        results["rust-contracts-post"] = "failure"
        self.assertNotEqual(v.gate(planned, results, "abc", "abc"), [])

    def test_every_selected_job_exists_and_is_gated_by_its_own_plan_entry(self):
        jobs = self.jobs()
        planned = v.plan("push", [])
        for job in planned["run"]:
            with self.subTest(job=job):
                self.assertIn(job, jobs)
                condition = re.search(r"^    if: (.+)$", jobs[job], re.M)
                self.assertIsNotNone(condition, f"{job} has no if")
                self.assertIn(f"fromJSON(needs.plan.outputs.run)['{job}']", condition.group(1))
                self.assertIsNotNone(re.search(r"^    needs: \[?plan\b", jobs[job], re.M), f"{job} must need plan")

    def test_every_selected_job_selects_the_jobs_it_needs(self):
        jobs = self.jobs()
        for changes in ([], modified("tui/test/foo.test.ts"), modified("web-console/src/presentation/a.tsx"),
                        modified("web-console/host/workbench.ts"), modified("README.md"), modified("src/lib.rs")):
            run = v.plan("pull_request", changes)["run"]
            for job, selected in run.items():
                needs = re.search(r"^    needs: \[?([^\]\n]+)\]?$", jobs[job], re.M).group(1)
                for need in {n.strip() for n in needs.split(",")} - {"plan"}:
                    with self.subTest(job=job, need=need, changes=changes):
                        self.assertTrue(not selected or run[need])

    def test_tui_installs_the_prepared_executables_instead_of_building(self):
        job = self.jobs()["tui"]
        self.assertIn("needs: [plan, browser-prepare]", job)
        self.assertIn("uses: ./.github/actions/browser-inputs", job)
        self.assertIn("executables-only: 'true'", job)
        self.assertNotIn("cargo build", job)

    def test_the_protocol_check_runs_the_prepared_generator_instead_of_building(self):
        jobs = self.jobs()
        job = jobs["app-server-protocol"]
        self.assertIn("needs: [plan, browser-prepare]", job)
        self.assertIn("uses: ./.github/actions/browser-inputs", job)
        self.assertIn("executables-only: 'true'", job)
        for absent in ("cargo ", "rust-toolchain", "rust-cache", "libclang"):
            self.assertNotIn(absent, job)
        self.assertLess(job.index("browser-inputs"), job.index("run: pnpm check:prepared"))
        self.assertIn("run: pnpm typecheck", job)
        self.assertIn("node scripts/browser-artifact.ts pack", jobs["browser-prepare"])
        scripts = json.loads((ROOT / "protocol/app-server/package.json").read_text())["scripts"]
        self.assertEqual(scripts["generate"], "cargo run --manifest-path ../../Cargo.toml --locked "
                         "--example generate_app_server_protocol && node generate.mjs")
        self.assertEqual(scripts["check"], "pnpm generate && pnpm check:drift")
        self.assertEqual(scripts["check:prepared"], "../../target/debug/examples/generate_app_server_protocol "
                         "&& node generate.mjs && pnpm check:drift")
        artifact = (ROOT / "web-console/scripts/browser-artifact.ts").read_text()
        self.assertIn("'--example', 'generate_app_server_protocol'", artifact)
        self.assertIn("'target/debug/examples/generate_app_server_protocol'", artifact)
        for event, changes in (("push", []), ("pull_request", modified("src/lib.rs")),
                               ("pull_request", modified("README.md"))):
            run = v.plan(event, changes)["run"]
            self.assertTrue(not run["app-server-protocol"] or run["browser-prepare"], (event, changes))

    def test_jobs_outside_the_plan_have_explicit_verification_ownership(self):
        jobs = self.jobs()
        planned = v.plan("push", [])
        self.assertEqual(
            set(jobs) - set(planned["run"]),
            {"plan", "notifications", "verification", "installed-macos"},
        )
        self.assertIn(
            "if: github.event_name == 'workflow_dispatch' && inputs.installed_macos",
            jobs["installed-macos"],
        )
        gate = jobs["verification"]
        for job in planned["run"]:
            self.assertIn(job, gate, f"the gate must need {job}")
        self.assertIn("if: always()", gate)

    def test_full_linux_discovery_covers_every_executing_job_with_local_receipts(self):
        jobs = self.jobs()
        executing = set()
        checked = set()
        for job, body in jobs.items():
            if "VERIFICATION_PROFILE: full" not in body or "runs-on: ubuntu-" not in body:
                continue
            if any("rust_test_shards.py run" in line or ("cargo test " in line and "--no-run" not in line)
                   for line in body.splitlines() if not line.strip().startswith("#")):
                executing.add(job)
            for command in re.findall(r'(?:--example check_test_lanes --|"\$RUNNER_TEMP/check_test_lanes") (.*)', body):
                checked.update(re.findall(r"--job ([\w-]+)", command))
                receipts = re.findall(r'--receipt "\$RUNNER_TEMP/([^"]+)"', command)
                if job == 'rust-docs':
                    self.assertEqual(command, '--job rust-docs')
                    continue
                producers = ['rust-member-build', 'rust-contracts'] if job == 'rust-contracts-post' else [job]
                self.assertTrue(receipts, job)
                for receipt in receipts:
                    self.assertTrue(any("RUSTX_PREPARED_JSON_OUT: ${{ runner.temp }}/" + receipt in jobs[p]
                                        for p in producers), receipt)
        self.assertEqual(checked, executing)

    def test_edits_cannot_shadow_the_required_check_with_a_skipped_run(self):
        workflow = WORKFLOW.read_text()
        self.assertIn("types: [opened, synchronize, reopened, edited]", workflow)
        jobs = self.jobs()
        for job in ("plan", "notifications"):
            self.assertNotRegex(jobs[job], r"(?m)^    if:")
        gate = jobs["verification"]
        self.assertRegex(gate, r"(?m)^    name: Merge verification$")
        self.assertRegex(gate, r"(?m)^    if: always\(\)$")

    def test_rust_profiles_match_the_lane_check_declarations(self):
        jobs = self.jobs()
        self.assertNotIn("rust-fast", jobs)
        self.assertIn("VERIFICATION_PROFILE: fast\n", jobs["rust-platform-core"])
        for job in ("rust-contracts", "rust-platform-boundaries"):
            self.assertIn("VERIFICATION_PROFILE: full", jobs[job])
        self.assertIn('CARGO_BUILD_JOBS: "1"', jobs['rust-contracts'])
        self.assertIn('CARGO_BUILD_JOBS: "2"', jobs["rust-member-build"])
        # macOS lanes overlap two codegen workers; one rustX compilation peaks
        # near 3.5 GB RSS, so -j2 stays under the 7 GB runner (see ci.yml).
        for job in ("rust-platform-core", "rust-platform-boundaries"):
            self.assertIn('CARGO_BUILD_JOBS: "2"', jobs[job])


class StackedMergeGit(unittest.TestCase):
    """Real-git regressions for stacked Merge verification parents."""

    GIT_IDENTITY = ("-c", "user.name=test", "-c", "user.email=test@example.com")

    def git(self, repo, *args):
        return subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, text=True)

    def git_commit(self, repo, *args):
        return self.git(repo, *self.GIT_IDENTITY, *args)

    def commit_tree(self, repo, message):
        self.git(repo, "add", "-A")
        self.git_commit(repo, "commit", "--allow-empty", "-m", message)
        return self.git(repo, "rev-parse", "HEAD").stdout.strip()

    def test_tree_equivalent_stack_merge_is_accepted_and_foreign_content_is_rejected(self):
        planned = v.plan("pull_request", modified("README.md"))
        with tempfile.TemporaryDirectory() as repo:
            self.git(repo, "init", "-b", "main")
            (pathlib.Path(repo) / "README.md").write_text("base\n", encoding="utf-8")
            base = self.commit_tree(repo, "base")

            # A branch literally named `head` makes every `HEAD` lookup
            # ambiguous on case-insensitive filesystems (macOS APFS).
            self.git(repo, "checkout", "-b", "stack-head")
            (pathlib.Path(repo) / "README.md").write_text("head\n", encoding="utf-8")
            head = self.commit_tree(repo, "head")

            self.git(repo, "checkout", "-b", "stack-equiv", base)
            equiv = self.commit_tree(repo, "stack-equiv-empty")
            self.git_commit(repo, "merge", "--no-ff", "-m", "tested", head)
            merge = self.git(repo, "rev-parse", "HEAD").stdout.strip()
            parents = self.git(repo, "rev-list", "--parents", "-n", "1", merge).stdout.split()
            tested = {"merge": parents[0], "parents": parents[1:], "base": base}

            self.git(repo, "checkout", "-b", "stack-foreign", base)
            (pathlib.Path(repo) / "impl.txt").write_text("extra\n", encoding="utf-8")
            foreign = self.commit_tree(repo, "foreign")
            self.git_commit(repo, "merge", "--no-ff", "-m", "tested-foreign", head)
            merge_f = self.git(repo, "rev-parse", "HEAD").stdout.strip()
            parents_f = self.git(repo, "rev-list", "--parents", "-n", "1", merge_f).stdout.split()
            tested_f = {"merge": parents_f[0], "parents": parents_f[1:], "base": base}

            self.git(repo, "checkout", "-b", "h1", base)
            (pathlib.Path(repo) / "x").write_text("new\n", encoding="utf-8")
            h1 = self.commit_tree(repo, "h1")
            self.git(repo, "checkout", "-b", "h2")
            (pathlib.Path(repo) / "y").write_text("y\n", encoding="utf-8")
            h2 = self.commit_tree(repo, "h2")
            self.git(repo, "checkout", "-b", "reverted", h1)
            self.git_commit(repo, "revert", "--no-edit", h1)
            reverted = self.git(repo, "rev-parse", "HEAD").stdout.strip()
            self.git_commit(repo, "merge", "--no-ff", "-m", "tested-reverted", h2)
            merge_r = self.git(repo, "rev-parse", "HEAD").stdout.strip()
            parents_r = self.git(repo, "rev-list", "--parents", "-n", "1", merge_r).stdout.split()
            tested_r = {"merge": parents_r[0], "parents": parents_r[1:], "base": base}

            previous = os.getcwd()
            try:
                os.chdir(repo)
                self.assertEqual(v.git_tree(equiv), v.git_tree(base))
                self.assertNotEqual(v.git_tree(foreign), v.git_tree(base))
                self.assertEqual(v.gate(planned, passing(planned), head, head, tested), [])
                errors = v.gate(planned, passing(planned), head, head, tested_f)
                self.assertEqual(len(errors), 1)
                self.assertIn("tested merge commit", errors[0])
                self.assertEqual(v.git_tree(reverted), v.git_tree(base))
                self.assertNotEqual(v.merge_tree(base, h2), v.git_tree(merge_r))
                errors_r = v.gate(planned, passing(planned), h2, h2, tested_r)
                self.assertEqual(len(errors_r), 1)
                self.assertIn("tested merge commit", errors_r[0])
            finally:
                os.chdir(previous)


if __name__ == "__main__":
    unittest.main()
