"""Offline checks for formal skills in the existing test-support CI lane."""

import re
import unittest

from formal_checks import DURABLE_MODELS, REQUEST_MODELS, theorem_lines
from verify_lifecycles import CASES, SKILLS, load_model


def required_models():
    for skill, names in [('request-input', REQUEST_MODELS), ('rustx-durable', DURABLE_MODELS)]:
        for name in names:
            yield SKILLS / f'verify-{skill}' / 'model' / name
    for name, (skill, _) in CASES.items():
        yield SKILLS / f'verify-{skill}' / 'model' / name


class FormalSkills(unittest.TestCase):
    def assert_inventory(self, models):
        self.assertCountEqual(sorted(models), sorted(required_models()))

    def test_entire_model_removal_is_detected(self):
        with self.assertRaisesRegex(AssertionError, 'Summary'):
            self.assert_inventory([model for model in required_models() if model.name != 'Summary'])

    def test_models_have_paired_proofs_and_audits(self):
        models = {p.with_suffix('') for ext in ('tla', 'lean')
                  for p in SKILLS.glob(f'verify-*/model/*.{ext}')}
        self.assert_inventory(models)
        for model in sorted(models):
            with self.subTest(model=model.name):
                for suffix in ('.cfg', '.tla', '.lean'):
                    path = model.with_suffix(suffix)
                    self.assertTrue(path.is_file(), f'Add the missing companion {path}')
                lean = model.with_suffix('.lean').read_text()
                claims = theorem_lines(lean).keys()
                self.assertTrue(claims, f'Prove a public property in {model.name}.lean')
                self.assertCountEqual(
                    claims, re.findall(r'^\s*#print\s+axioms\s+(\w+)', lean, re.MULTILINE),
                    f'Add #print axioms for every public theorem in {model.name}.lean',
                )

    def test_lifecycle_checks_have_live_mutations(self):
        for name in CASES:
            with self.subTest(model=name):
                load_model(name)
