import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import native_companions
import trace_artifacts as traces
import verify_traces
from prepare_native_tests import sha256_file


class TraceArtifacts(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.parent = Path(tmp.name)
        self.enterContext(patch.dict(os.environ, {'CARGO_TARGET_DIR': tmp.name, 'RUSTFLAGS': ''}))
        for key in list(os.environ):
            if key.startswith('CARGO_PROFILE_') or key == 'CARGO_ENCODED_RUSTFLAGS':
                del os.environ[key]
        self.debug = self.parent / 'debug'
        metadata = traces.workspace()
        for role, name in traces.PACKAGES_BY_ROLE.items():
            package, = [p for p in metadata['packages'] if p['name'] == name]
            target, = [t for t in package['targets'] if t['kind'] == ['lib']]
            build = self.debug / 'build' / name / '1234'
            harness = build / 'out' / (target['name'] + '-1234')
            harness.parent.mkdir(parents=True)
            (build / 'fingerprint').mkdir()
            (build / 'fingerprint' / f"test-lib-{target['name']}.json").write_text(
                json.dumps({'compile_kind': 0, 'rustflags': []}))
            tests = [t for model, ids in traces.TESTS.items() if traces.role_for(model) == role for t in ids]
            harness.write_text(f'''#!/usr/bin/env python3
import sys, os
tests = {tests!r}
if sys.argv[1] == '--list':
    for test in tests:
        print(test + ': test')
else:
    assert sys.argv[1] == '--exact' and sys.argv[2] in tests
    assert os.environ['RUSTX_TLC_TRACE'] == '1'
    print('TLC_OBS ["test", "' + sys.argv[2] + '"]')
    print('test result: ok. 1 passed;')
''')
            harness.chmod(0o755)
            if role == 'root':
                for binary in ('rustx', 'workflow-renderer'):
                    path = self.debug / binary
                    path.write_text(binary)
                    path.chmod(0o755)
                    (harness.parent / binary).hardlink_to(path)
            row = {'reason': 'compiler-artifact', 'package_id': package['id'],
                   'manifest_path': package['manifest_path'], 'target': target,
                   'profile': {'opt_level': '0', 'debug_assertions': True, 'overflow_checks': True,
                               'test': True, 'debuginfo': 'line-tables-only'},
                   'features': list(package['features']), 'filenames': [str(harness)],
                   'executable': str(harness), 'rustx_sha256': sha256_file(harness)}
            receipt = self.parent / f'{role}.json'
            inputs = traces.expected(role, metadata)
            finished = {'reason': 'build-finished', 'success': True, 'rustx_head': inputs['git_head'],
                        'rustx_binaries': {name: sha256_file(self.debug / name) for name in inputs['binaries']}}
            receipt.write_text(json.dumps(row) + '\n' + json.dumps(finished) + '\n')
            traces.package_trace(role, receipt, self.parent / role)

        helpers = self.parent / 'helpers'
        helpers.mkdir()
        inputs = native_companions.identity()
        hashes = {}
        for names in inputs['packages'].values():
            for name in names:
                helper = helpers / name
                helper.write_text(name)
                helper.chmod(0o755)
                hashes[name] = sha256_file(helper)
        (helpers / 'manifest.json').write_text(json.dumps({'inputs': inputs, 'sha256': hashes}))

    def test_prepared_runs_every_exact_witness(self):
        with patch('sys.argv', ['verify_traces.py', '--prepared', str(self.parent)]), \
                patch.object(verify_traces, 'prepare', side_effect=AssertionError), \
                patch.object(verify_traces, 'compare') as compare:
            verify_traces.main()
        self.assertCountEqual([call.args[1] for call in compare.call_args_list],
                              [test for tests in traces.TESTS.values() for test in tests])
        traces.prepared_harnesses(self.parent)
        for name in native_companions.package_names():
            self.assertEqual((self.parent / 'root' / name).read_text(), name)
        for call in compare.call_args_list:
            model, test, events = call.args
            self.assertIn('::', test)
            self.assertEqual(events, [['test', test]])

    def test_rejects_wrong_build_or_test_identity(self):
        path = self.parent / 'member/manifest.json'
        manifest = json.loads(path.read_text())
        for field in ('git_head', 'rustc_version', 'cargo_version', 'target_triple', 'profile',
                      'features', 'flags', 'cargo_lock_sha256', 'tests'):
            with self.subTest(field=field):
                path.write_text(json.dumps({**manifest, 'inputs': {**manifest['inputs'], field: None}}))
                with self.assertRaises(ValueError):
                    traces.prepared_harnesses(self.parent)

    def test_rejects_helpers_from_another_checkout(self):
        path = self.parent / 'helpers/manifest.json'
        manifest = json.loads(path.read_text())
        manifest['inputs']['git_head'] = 'wrong'
        path.write_text(json.dumps(manifest))
        with self.assertRaisesRegex(ValueError, 'incompatible companion'):
            traces.prepared_harnesses(self.parent)
        self.assertFalse((self.parent / 'root/interactive-supervisor').exists())

    def test_rejects_missing_id_even_with_correct_hash(self):
        path = self.parent / 'member/manifest.json'
        manifest = json.loads(path.read_text())
        harness = path.parent / 'harness'
        harness.write_text(harness.read_text().replace('tests::', 'other::'))
        manifest['sha256']['harness'] = sha256_file(harness)
        path.write_text(json.dumps(manifest))
        with self.assertRaises(ValueError):
            traces.prepared_harnesses(self.parent)

    def test_rejects_corrupt_harness_or_companion(self):
        for name in ('member/harness', 'root/harness', 'helpers/interactive-supervisor'):
            with self.subTest(name=name):
                path = self.parent / name
                data = path.read_bytes()
                path.write_bytes(b'changed')
                with self.assertRaises(ValueError):
                    traces.prepared_harnesses(self.parent)
                path.write_bytes(data)
        (self.parent / 'helpers/rustx-code-mode-worker').unlink()
        with self.assertRaises(ValueError):
            traces.prepared_harnesses(self.parent)

    def test_rejects_changed_flags_or_staged_binary(self):
        receipt = self.parent / 'root.json'
        with patch.dict(os.environ, RUSTFLAGS='--cfg rustx_loom'):
            with self.assertRaises(ValueError):
                traces.package_trace('root', receipt, self.parent / 'bad')
        harness = Path(json.loads(receipt.read_text().splitlines()[0])['executable'])
        sibling = harness.parent / 'workflow-renderer'
        sibling.unlink()
        sibling.write_text('wrong build')
        sibling.chmod(0o755)
        with self.assertRaises(ValueError):
            traces.package_trace('root', receipt, self.parent / 'bad')

    def test_rejects_lost_mode_and_links(self):
        path = self.parent / 'root/workflow-renderer'
        path.chmod(0o644)
        with self.assertRaises(ValueError):
            traces.prepared_harnesses(self.parent)
        path.unlink()
        path.symlink_to(self.debug / path.name)
        with self.assertRaises(ValueError):
            traces.prepared_harnesses(self.parent)

    def test_rejects_stale_cargo_receipt(self):
        receipt = self.parent / 'root.json'
        row, finished = receipt.read_text().splitlines()
        for field, value in [('rustx_sha256', 'bad'), ('features', []), ('package_id', 'other'),
                             ('profile', {'test': True})]:
            with self.subTest(field=field):
                receipt.write_text(json.dumps({**json.loads(row), field: value}) + '\n' + finished)
                with self.assertRaises(ValueError):
                    traces.package_trace('root', receipt, self.parent / 'bad')


if __name__ == '__main__':
    unittest.main()
