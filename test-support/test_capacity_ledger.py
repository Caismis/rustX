"""Check the #666 register against the original inventory and issue crosswalk."""

import csv
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / 'docs'
FINDINGS = {
    'F01': 'K01 CL01 CL30',
    'F02': 'K01 CL02 CL05',
    'F03': 'K01 CL08 CL12',
    'F04': 'K01 CL09',
    'F05': 'CL06 CL24 CL29',
    'F06': 'K01 CL02 CL03 CL06 CL29',
    'F07': 'CL18',
    'F08': 'S02 T07 U35',
    'F09': 'T04 U35',
    'F10': 'S14 T16 K23 U35',
    'F11': 'S10 T20',
    'F12': 'SCH05 K43',
    'F13': 'SCH06',
    'F14': 'S01 S04 T01 T03 T05 R2',
    'F15': 'S07 K08 T15',
    'F16': 'T14 K47 S30',
    'F17': 'D01',
    'F18': 'K03 CL21 CL24 CL25',
    'F19': 'D03',
    'F20': 'K07',
    'F21': 'U05 U10',
    'F22': 'K38 CL23 U20 U24 U25',
    'F23': 'U21',
    'F24': 'D02',
    'F25': 'U32',
    'F26': 'U30 K32',
    'CAD01': 'U11 U12 U13',
}


class CapacityLedger(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with (DOCS / 'capacity-baseline.tsv').open(encoding='utf-8', newline='') as table:
            cls.rows = list(csv.DictReader(table, delimiter='\t', quoting=csv.QUOTE_NONE))
        cls.record = (DOCS / 'capacity-verification.md').read_text(encoding='utf-8')

    def test_original_inventory(self):
        sizes = {'S': 35, 'K': 48, 'U': 38, 'CL': 30, 'T': 22, 'W': 15, 'SCH': 6, 'D': 5}
        expected = {f'{prefix}{n:02}' for prefix, size in sizes.items() for n in range(1, size + 1)}
        expected.update(['R1', 'R2', 'R3', 'R4'])
        self.assertCountEqual([row['ID'] for row in self.rows], expected)
        for row in self.rows:
            with self.subTest(id=row['ID']):
                self.assertNotIn(None, row)
                self.assertTrue(all(value and value.strip() for value in row.values()))
                self.assertFalse(row['Decision'].startswith('Keep baseline'))

    def test_overlapping_findings_and_deferral(self):
        verification = {'V01', 'V02', 'V03', 'V04', 'V05'}
        actual = {}
        for row in self.rows:
            tags = row['Findings'].split(',')
            self.assertIn('V01', tags)
            self.assertEqual(len(tags), len(set(tags)))
            for tag in tags:
                actual.setdefault(tag, set()).add(row['ID'])
            state = row['State']
            self.assertIn(state, {
                'documented', 'deferred',
                'implemented-and-verified', 'retained-and-verified',
            }, row['ID'])
            self.assertEqual(state == 'deferred', 'CAD01' in tags, row['ID'])
            if state == 'documented':
                self.assertEqual(row['ID'], 'CL17')
            if any(tag.startswith('F') for tag in tags):
                self.assertEqual(state, 'implemented-and-verified', row['ID'])
        self.assertEqual(set(actual), set(FINDINGS) | verification)
        for tag, ids in FINDINGS.items():
            self.assertEqual(actual[tag], set(ids.split()), tag)
        for tag in verification | {'CAD01'}:
            self.assertIn(tag, self.record)

    def assert_anchor(self, path, source, anchor):
        scope, _, declaration = anchor.rpartition(' > ')
        if scope:
            block = re.findall(rf'^{re.escape(scope)}\b[^\n]*\{{.*?^\}}', source, re.MULTILINE | re.DOTALL)
            self.assertEqual(len(block), 1, f"Use a unique enclosing declaration in {path}: {scope}")
            source = block[0]
        matches = re.findall(rf'^\s*{re.escape(declaration)}(?!\w)', source, re.MULTILINE)
        self.assertEqual(len(matches), 1, f"Update the capacity register with a unique declaration in {path}: {anchor}")

    def test_anchor_survives_line_motion_but_not_a_rename(self):
        symbol = 'const MAX_RETAINED_CONNECTION_FACTS'
        source = f'\n\n{symbol}: usize = 32;'
        self.assert_anchor('connection.rs', source, symbol)
        for broken in (source.replace(symbol, symbol + '_OLD'), '// ' + source.strip(), source + source):
            with self.assertRaisesRegex(AssertionError, 'unique declaration'):
                self.assert_anchor('connection.rs', broken, symbol)

    def test_candidate_anchors(self):
        files = {}

        def source_for(path):
            if path not in files:
                source = (ROOT / path).resolve()
                self.assertTrue(source.is_relative_to(ROOT))
                files[path] = source.read_text(encoding='utf-8')
            return files[path]

        for row in self.rows:
            with self.subTest(id=row['ID']):
                for side, key in [('Owner', 'Owner entry path'), ('Consumer', 'Consumer path')]:
                    symbol = row[f'{side} symbol']
                    self.assertNotEqual(symbol, '—')
                    self.assert_anchor(row[key], source_for(row[key]), symbol)
                anchors = row['Test anchors'].split(' | ')
                results = row['Observed'].split(' | ')
                self.assertEqual(len(anchors), len(set(anchors)))
                self.assertEqual(len(anchors), len(results))
                self.assertLessEqual(set(results), {'runtime', 'compaction', 'client', 'bootstrap', 'crates', 'integrated', 'tree', 'tui', 'web', 'browser'})
                for anchor, result in zip(anchors, results):
                    path, name = anchor.split('#', 1)
                    self.assertTrue(name.strip())
                    if path.endswith('.rs'):
                        pattern = rf'^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn {re.escape(name)}\('
                    else:
                        pattern = rf"""^\s*(?:it|test)\((['"`]){re.escape(name)}\1"""
                    matches = re.findall(pattern, source_for(path), re.MULTILINE)
                    self.assertEqual(len(matches), 1, f"Update Test anchors to a unique test declaration in {path}: {name}")
                    if not path.endswith('.rs'):
                        suite = 'browser' if '/e2e/' in path else 'web' if path.startswith('web-console/') else 'tui'
                        self.assertEqual(result, suite)
                    if result == 'tree':
                        self.assertIn('tree', row['Evidence record'].split(','))
                    if result == 'compaction':
                        self.assertTrue(path.startswith('tests/conformance/'))
                if row['State'] == 'deferred':
                    expected = 'assembly unavailable'
                elif row['State'] == 'documented':
                    expected = 'direct IDs only'
                else:
                    expected = 'listed checks passed'
                self.assertEqual(row['Disposition'], expected)

    def test_evidence_resolves(self):
        traces = re.findall(r'^\| (F\d+) \| (.+?) \| (.+?) \|$', self.record, re.MULTILINE)
        self.assertCountEqual([trace[0] for trace in traces], set(FINDINGS) - {'CAD01'})
        for tag, owners, check in traces:
            locations = re.findall(r'`([^`]+):(\d+)`', owners)
            self.assertTrue(locations and check.strip(), tag)
            for path, line in locations:
                self.assertGreater(int(line), 0, tag)
                self.assertTrue((ROOT / path).is_file(), tag)
        records = set(re.findall(r'^\| ([a-z]+) \|', self.record, re.MULTILINE))
        records.update(re.findall(r'^\*\*([a-z]+) \(', self.record, re.MULTILINE))
        self.assertIn('### CAD01 assembly', self.record)
        records.add('assembly')
        for row in self.rows:
            with self.subTest(id=row['ID']):
                keys = row['Evidence record'].split(',')
                self.assertLessEqual(set(keys), records)
                if row['State'].endswith('-and-verified'):
                    self.assertIn(f"`{row['ID']}`", self.record)
