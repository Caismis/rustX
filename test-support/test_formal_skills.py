"""Offline checks for formal skills in the existing test-support CI lane."""

import io
import re
import sys
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from formal_checks import DURABLE_MODELS, REQUEST_MODELS, check_lean, check_tlc, theorem_lines
from verify_lifecycles import (
    CASES, MODELS, SKILLS, checks, execute, load_model, main, require_witnesses, rust_tests, witnesses,
)


def required_models():
    for skill, names in [('request-input', REQUEST_MODELS), ('rustx-durable', DURABLE_MODELS)]:
        for name in names:
            yield SKILLS / f'verify-{skill}' / 'model' / name
    for name, skill in MODELS.items():
        yield SKILLS / f'verify-{skill}' / 'model' / name


class FormalSkills(unittest.TestCase):
    def assert_inventory(self, models):
        self.assertCountEqual(sorted(models), sorted(required_models()))

    def test_entire_model_removal_is_detected(self):
        with self.assertRaisesRegex(AssertionError, 'Summary'):
            self.assert_inventory([model for model in required_models() if model.name != 'Summary'])

    def test_registered_models_and_proof_audits(self):
        models = {p.with_suffix('') for ext in ('tla', 'lean')
                  for p in SKILLS.glob(f'verify-*/model/*.{ext}')}
        self.assert_inventory(models)
        for model in sorted(models):
            with self.subTest(model=model.name):
                for suffix in ('.cfg', '.tla'):
                    path = model.with_suffix(suffix)
                    self.assertTrue(path.is_file(), f'Add the missing companion {path}')
                if model.name in MODELS:
                    lean = load_model(model.name)[2]
                    if lean is None:
                        continue
                else:
                    lean = model.with_suffix('.lean').read_text()
                claims = theorem_lines(lean).keys()
                self.assertTrue(claims, f'Prove a public property in {model.name}.lean')
                self.assertCountEqual(
                    claims, re.findall(r'^\s*#print\s+axioms\s+(\w+)', lean, re.MULTILINE),
                    f'Add #print axioms for every public theorem in {model.name}.lean',
                )

    def fixture(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        model = Path(tmp.name) / "verify-fixture/model"
        model.mkdir(parents=True)
        (model / "Fixture.tla").write_text("Safe == TRUE")
        (model / "Fixture.cfg").write_text("INVARIANT Safe")
        (model / "mutations.json").write_text('[["Safe","TRUE","FALSE"]]')
        self.enterContext(patch("verify_lifecycles.SKILLS", Path(tmp.name)))
        self.enterContext(patch.dict(MODELS, {"Fixture": "fixture"}))
        self.enterContext(patch.dict(CASES, {"Fixture": ("fixture", ["safe"])}))
        return model

    def test_tlc_only_runs_mutations_and_witnesses_without_lean(self):
        self.fixture()
        with patch("verify_lifecycles.check_tlc") as tlc, patch(
            "verify_lifecycles.subprocess.run"
        ), patch("verify_lifecycles.run", return_value="test suite::safe ... ok") as cargo, patch(
            "formal_checks.run", side_effect=AssertionError("Unexpected Lean invocation")
        ):
            main(["--jobs", "1", "Fixture"])
        self.assertEqual([call.args[2:] for call in tlc.call_args_list], [
            ("Safe == TRUE", "INVARIANT Safe"),
            ("Safe == FALSE", "INVARIANT Safe", "Safe"),
        ])
        self.assertIn("safe", cargo.call_args.args[0])

    def test_parallel_runs_report_in_order_and_stop_at_the_first_failure(self):
        def tlc(tmp, name, spec, config, rule=None):
            self.assertEqual(list(tmp.iterdir()), [], "every run needs its own directory")
            (tmp / "states").mkdir()
            time.sleep(0.2 if spec == "slow" else 0)
            if spec == "broken":
                sys.exit(f"{name} {rule} survived")
            print(f"{name} {spec} {rule}")

        tasks = [("tlc", "A", "slow", "cfg"), ("tlc", "A", "fast", "cfg", "P"),
                 ("tlc", "B", "fast", "cfg"), ("tlc", "B", "broken", "cfg", "Q"), ("tlc", "C", "fast", "cfg")]
        for jobs in (1, 4):
            with self.subTest(jobs=jobs), patch("verify_lifecycles.check_tlc", tlc):
                output = io.StringIO()
                with redirect_stdout(output), self.assertRaisesRegex(SystemExit, "^B Q survived$"):
                    execute(tasks, jobs)
                self.assertEqual(output.getvalue(), "A\nA slow None\nA fast P\nB\nB fast None\n")
                output = io.StringIO()
                with redirect_stdout(output):
                    execute(tasks[:3], jobs)
                self.assertEqual(output.getvalue(), "A\nA slow None\nA fast P\nB\nB fast None\n")

    def test_every_control_is_its_own_task_in_serial_order(self):
        self.assertEqual(checks("M", "a b", "cfg", "x y", [["P", "a", "c"], ["lean:t", "x", "z"]]), [
            ("tlc", "M", "a b", "cfg"), ("lean", "M", "x y"),
            ("tlc", "M", "c b", "cfg", "P"), ("lean", "M", "z y", "t"),
        ])

    def test_tlc_only_requires_invariant_controls(self):
        model = self.fixture()
        (model / "mutations.json").write_text("[]")
        with self.assertRaisesRegex(SystemExit, "Safe"):
            load_model("Fixture")

    def test_proofs_must_match_declared_controls(self):
        model = self.fixture()
        proof = model / "Fixture.lean"
        proof.write_text("theorem safe : True := trivial")
        with self.assertRaisesRegex(SystemExit, "Undeclared"):
            load_model("Fixture")
        proof.unlink()
        (model / "mutations.json").write_text(
            '[["Safe","TRUE","FALSE"],["lean:safe","True","False"]]'
        )
        with self.assertRaisesRegex(SystemExit, "Missing Lean proof"):
            load_model("Fixture")
        proof.write_text("")
        with self.assertRaisesRegex(SystemExit, "public theorem"):
            load_model("Fixture")

    def test_missing_individual_proof_control_is_detected(self):
        name = "SubagentLifecycle"
        mutations = load_model(name)[3]
        target = "lean:sibling_cannot_replace_winner"
        with patch("verify_lifecycles.json.loads", return_value=[m for m in mutations if m[0] != target]):
            with self.assertRaisesRegex(SystemExit, target):
                load_model(name)

    def test_native_witnesses_run_in_their_own_package(self):
        owners = {"GoalLifecycle": "rustx-durable", "ExecutionTransport": "rustx-execution-server",
                  "AgentLoop": "rustx"}
        outputs = ["\n".join(f"test suite::{case} ... ok" for case in witnesses([model]))
                   for model in owners]
        with patch("verify_lifecycles.subprocess.run") as prepare, patch(
            "verify_lifecycles.run", side_effect=outputs
        ) as run:
            rust_tests(list(owners))
        prepare.assert_called_once()
        self.assertEqual(run.call_count, len(owners))
        for call, (model, package) in zip(run.call_args_list, owners.items()):
            command = call.args[0]
            self.assertEqual(command[command.index("-p") + 1], package)
            self.assertEqual(command[command.index("--") + 1:command.index("--test-threads=1")],
                             witnesses([model]))

    def test_witness_must_be_present_once(self):
        tests = witnesses(CASES)
        paths = [f"lib::suite::{case}" for case in tests]
        require_witnesses(tests, paths)
        for broken in (paths[1:], paths + paths[:1], [paths[0] + "_other", *paths[1:]]):
            with self.assertRaisesRegex(SystemExit, tests[0]):
                require_witnesses(tests, broken)
        with patch.dict(CASES, {"Empty": ("empty", [])}):
            with self.assertRaisesRegex(SystemExit, "Empty"):
                witnesses(["Empty"])

    def test_inline_attribute_requires_audit_and_control(self):
        source = (
            "namespace Fixture\n"
            "theorem ordinary : True := trivial\n"
            "@[simp] theorem extra (n : Nat) : n + 0 = n := rfl\n"
            "#print axioms ordinary\n"
            "end Fixture\n"
        )
        self.assertEqual(theorem_lines(source), {"ordinary": 2, "extra": 3})
        model = self.fixture()
        (model / "Fixture.lean").write_text(source)
        (model / "mutations.json").write_text(
            '[["Safe","TRUE","FALSE"],["lean:ordinary","True","False"]]'
        )
        with self.assertRaisesRegex(SystemExit, "lean:extra"):
            load_model("Fixture")
        audit = "'Fixture.ordinary' does not depend on any axioms"
        with patch("formal_checks.run", return_value=audit):
            with self.assertRaisesRegex(SystemExit, "Incomplete axiom audit"):
                check_lean(model, "Fixture", source)

    def test_unsupported_declaration_fails_closed(self):
        with self.assertRaisesRegex(SystemExit, "Unsupported theorem declaration on line 2"):
            theorem_lines("namespace Fixture\ntheorem\n  extra : True := trivial")

    def test_a_parser_error_cannot_kill_a_proof_mutant(self):
        source = "theorem exact_retry : False := by decide"
        audit = "'Reset.exact_retry' depends on axioms: [sorryAx]"
        with TemporaryDirectory() as tmp:
            for line, message in [(1, "unexpected token"), (2, "unsolved goals")]:
                output = f"Reset.lean:{line}:4: error: {message}\n{audit}"
                with patch("formal_checks.run", return_value=output), self.assertRaisesRegex(SystemExit, "proof failure"):
                    check_lean(Path(tmp), "Reset", source, "exact_retry")

    def test_untrusted_axioms_and_absent_audits_fail(self):
        with TemporaryDirectory() as tmp:
            for output in ("", "'Reset.safe' depends on axioms: [sorryAx]", "'Reset.safe' depends on axioms: [trustMe]"):
                with patch("formal_checks.run", return_value=output), self.assertRaises(SystemExit):
                    check_lean(Path(tmp), "Reset", "theorem safe : True := by trivial")

    def test_tlc_counterexample_keeps_lane_identities(self):
        action = "CloseData([data |-> 1, control |-> 3, generation |-> 1])"
        output = f"Invariant LateClose is violated\nState 7: <{action} line 19, col 17>\n"
        with TemporaryDirectory() as tmp, patch("formal_checks.run", return_value=output), \
                patch("builtins.print") as report:
            check_tlc(Path(tmp), "ExecutionTransport", "", "INVARIANT LateClose", "LateClose")
            report.assert_called_once_with(f"Rejected LateClose: {action}")

    def test_wrong_tlc_failure_cannot_kill_a_mutant(self):
        with TemporaryDirectory() as tmp:
            for output in ("Parse Error", "Invariant Other is violated"):
                with patch("formal_checks.run", return_value=output), self.assertRaises(SystemExit):
                    check_tlc(Path(tmp), "Reset", "", "INVARIANT Safe", "Safe")
