"""Check the resolved default build, including transitive feature unification."""

import subprocess
import unittest
from pathlib import Path


class ProductionFeatures(unittest.TestCase):
    def test_default_build_excludes_test_instrumentation(self):
        tree = subprocess.check_output(
            ['cargo', 'tree', '--locked', '--workspace', '--edges', 'normal,build',
             '--prefix', 'none', '--format', '{p}|{f}'],
            cwd=Path(__file__).resolve().parents[1], text=True,
        )
        test_only = {'test-support', 'test-hooks', 'test-fixtures', 'mcp-fixture', 'issue-387-profile'}
        for row in sorted(set(tree.splitlines())):
            self.assertNotIn(row.partition(' ')[0], {'loom', 'proptest', 'libfuzzer-sys', 'vstd'}, row)
            if row.startswith(('rustx ', 'rustx-')):
                package, features = row.removesuffix(" (*)").rsplit("|", 1)
                leaked = test_only.intersection(features.split(','))
                self.assertFalse(leaked, f'{package}: move {sorted(leaked)} to dev-dependencies')

    def test_all_features_build_excludes_verus(self):
        root = Path(__file__).resolve().parents[1]
        tree = subprocess.check_output(
            ['cargo', 'tree', '--locked', '--workspace', '--all-features', '--edges', 'normal,build',
             '--prefix', 'none', '--format', '{p}'], cwd=root, text=True)
        verus = [row for row in tree.splitlines() if row.startswith('vstd ')]
        self.assertFalse(verus, 'vstd must stay behind cfg(verus_only), outside --all-features')
