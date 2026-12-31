import json
import unittest
from io import BytesIO
from zipfile import ZipFile

import ci_inventory as ci


def libtest(names):
    return '\n'.join([*(f'test {name} ... ok' for name in names),
                      f'test result: ok. {len(names)} passed; 0 failed; 0 ignored;'])


class Attempt:
    def __init__(self, arm):
        self.id = 1 if arm == 'b' else 2
        self.run = dict(id=self.id, name=f'FULL comparison series-1-{arm}', head_sha=arm,
                        run_attempt=1, status='completed', conclusion='success', event='workflow_dispatch')
        root, members = [], []
        for model, (_, cases) in ci.CASES.items():
            target = members if model in ci.PACKAGES else root
            target.extend('tests::' + case for case in cases)
        self.files = {}
        for lane, tests in [('contracts', root), ('boundaries', ['some::boundary'])]:
            path = f'target/{arm}/rustx-{arm * 16}'
            keys = [f'{path}::{test}' for test in tests]
            self.files[f'rust-{lane}-inventory'] = (f'{lane}-inventory/inventory.json', dict(
                manifest={'git_head': arm}, harnesses={path: {'runnable': tests}},
                runnable=keys, shards=[keys]))
            self.files[f'rust-{lane}-shard-0'] = ('report.json', dict(shard=0, results=dict.fromkeys(keys, 'ok')))
        self.files['browser-inventory'] = ('browser-inventory.json', dict(
            commit=arm, selection='full', discovered=2,
            tests=[dict(id=f'{i}@web', file='a.ts') for i in '12']))
        self.results = [{'status': 'passed'}]
        self.files['web-console-browser-report'] = ('report.json', {'suites': [{'specs': [
            dict(id=i, file='a.ts', tests=[dict(projectName='web', results=self.results if i == '1'
                                               else [{'status': 'passed'}])]) for i in '12']}]})
        self.logs = {
            'Experimental verdict': f'FULL verification holds for commit `{arm}`',
            'Boundary suites coverage': f'Verified {len(root)} Rust witnesses',
            ci.MEMBERS: libtest(members) + f'\nVerified {len(members)} Rust witnesses',
            'TLA+ and Lean': '\n'.join([*ci.REQUEST_MODELS, *ci.DURABLE_MODELS, *ci.CASES,
                                       *(f'{name}: {result}' for name, result in ci.FLEET.items())]),
        }
        traces = []
        for model, tests in ci.TESTS.items():
            for test in tests:
                for name in ci.histories(test):
                    traces.append(f'{model} {name}: matched 7, negative control rejected at 2')
        client = '63 passed in 0.32s\n' + libtest(['client::bootstrap'])
        if arm == 'b':
            self.logs['Deterministic contracts (Linux)'] = ''
            self.logs[ci.BOUNDARY] = client
            self.logs[ci.COMBINED] = '\n'.join([*traces, libtest(ci.LOOM_MODELS)])
        else:
            self.logs['Contracts and boundary builds (Linux)'] = ''
            self.logs['Workspace member tests'] = self.logs.pop(ci.MEMBERS) + '\n' + client
            self.logs['Workspace doctests'] = ''
            self.logs['Workspace member builds (Linux)'] = ''
            self.logs[ci.LOOM] = libtest(ci.LOOM_MODELS)
            self.logs[ci.TRACE] = '\n'.join(traces)

    def api(self, path):
        kind, index, *rest = path.split('/')
        if kind == 'jobs':
            text = list(self.logs.values())[int(index)]
            return ''.join(f'2026-12-28T08:05:00Z {line}\n' for line in text.splitlines()).encode()
        if kind == 'artifacts':
            data = BytesIO()
            name, value = list(self.files.values())[int(index)]
            with ZipFile(data, 'w') as archive:
                archive.writestr(name, json.dumps(value))
            return data.getvalue()
        if not rest:
            return json.dumps(self.run)
        key, source = ('jobs', self.logs) if rest[0] == 'attempts' else ('artifacts', self.files)
        return json.dumps({key: [dict(name=name, id=i, conclusion='success') for i, name in enumerate(source)],
                           'total_count': len(source)})

    def collect(self):
        return ci.collect(self.api, self.id, self.run['head_sha'])


class InventoryTests(unittest.TestCase):
    def test_moved_checks_and_different_build_paths_match(self):
        b, c = Attempt('b').collect(), Attempt('c').collect()
        self.assertEqual(ci.compare(b, c), {})
        self.assertEqual(c['checks']['boundaries'], ['rustx::some::boundary'])
        self.assertIn('client::bootstrap', c['checks']['members'])
        self.assertIn('ExecutionTransport::tests::late_predecessor_close_preserves_successor_dispatch_and_confirmation',
                      c['checks']['witnesses'])

    def test_root_lane_check_output_in_member_tests_adds_no_results(self):
        c = Attempt('c')
        before = c.collect()
        c.logs['Workspace member tests'] += '\n' + '\n'.join([
            'reuse package=rustx target=lib features=["--all-features"] elapsed=18.9s path=target/x/rustx-x',
            'linux FULL job `rust-contracts-shard` step `Execute shard ${{ matrix.shard }}`: '
            'lib: 5629 runnable, 46 ignored selected',
            'test lane coverage holds on linux'])
        self.assertEqual(ci.compare(before, c.collect()), {})

    def test_verus_in_only_one_arm_breaks_job_parity(self):
        b = Attempt('b')
        b.logs['Verus production decisions'] = ''
        diff = ci.compare(b.collect(), Attempt('c').collect())
        self.assertEqual(diff['common_jobs']['lost'], {'Verus production decisions': 1})

    def test_requires_both_approval_orders(self):
        c = Attempt('c')
        c.logs[ci.TRACE] = c.logs[ci.TRACE].replace('::beta_first', '::alpha_first')
        with self.assertRaisesRegex(ValueError, 'trace witnesses'):
            c.collect()

    def test_losses_and_additions_keep_multiplicity_and_skips(self):
        c = Attempt('c')
        c.results[0]['status'] = 'skipped'
        c.logs['Workspace member tests'] += '\n' + libtest(['client::bootstrap'])
        diff = ci.compare(Attempt('b').collect(), c.collect())
        self.assertEqual(diff['browser']['lost'], {'a.ts::1@web': 1})
        self.assertEqual(diff['browser_skipped']['added'], {'a.ts::1@web': 1})
        self.assertEqual(diff['members']['added'], {'client::bootstrap': 1})

    def test_missing_common_job_and_unmatched_pair(self):
        b = Attempt('b')
        b.logs['Format and lint'] = ''
        c = Attempt('c')
        self.assertEqual(ci.compare(b.collect(), c.collect())['common_jobs']['lost'], {'Format and lint': 1})
        c.run['name'] = 'FULL comparison series-2-c'
        with self.assertRaises(ValueError):
            ci.compare(b.collect(), c.collect())

    def test_rejects_failed_or_retried_runs(self):
        for change in [dict(conclusion='failure'), dict(run_attempt=2), dict(status='in_progress')]:
            c = Attempt('c')
            c.run.update(change)
            with self.assertRaises(ValueError):
                c.collect()

    def test_rejects_missing_shard_results_and_browser_retries(self):
        c = Attempt('c')
        c.files['rust-boundaries-shard-0'][1]['results'].clear()
        with self.assertRaises(ValueError):
            c.collect()
        c = Attempt('c')
        c.results.append({'status': 'passed'})
        with self.assertRaises(ValueError):
            c.collect()

    def test_rejects_missing_fleet_scenario(self):
        c = Attempt('c')
        c.logs['TLA+ and Lean'] = c.logs['TLA+ and Lean'].replace('fifo: ', 'missing: ')
        with self.assertRaisesRegex(ValueError, 'Fleet'):
            c.collect()

    def test_rejects_missing_witness_even_at_equal_count(self):
        for job in (ci.TRACE, 'Workspace member tests', ci.LOOM):
            c = Attempt('c')
            first = c.logs[job].splitlines()[0]
            c.logs[job] = c.logs[job].replace(first, first.replace('::', '::wrong_', 1))
            with self.subTest(job=job), self.assertRaises(ValueError):
                c.collect()
