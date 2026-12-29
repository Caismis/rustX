import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


CLI = Path(__file__).with_name('member_tests.py').resolve()
COMMAND = 'cargo test --workspace --all-features --locked'
HARNESS = '''#!/bin/sh
set -eu
test "$PWD" = "$CARGO_MANIFEST_DIR"
test "$CARGO_PKG_NAME" = fixture
if [ "$1" = --list ]; then
    [ "$#" = 4 ] || echo 'one: test'
    echo 'later: test'
else
    echo 'test later ... ignored, needs setup'
    echo 'test one ... ok'
    echo 'test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out;'
fi
'''


class MemberTests(unittest.TestCase):
    def executable(self, path, text):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(0o755)
        return hashlib.sha256(text.encode()).hexdigest()

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.temp = self.root / 'temp'
        self.temp.mkdir()
        self.debug = self.root / 'target/debug'
        self.env = dict(os.environ, RUNNER_TEMP=str(self.temp), RUSTX_MEMBER_SUITE='members',
                        PATH=f"{self.root}:{os.environ['PATH']}", GITHUB_SHA='head')
        manifest = self.root / 'fixture/Cargo.toml'
        manifest.parent.mkdir()
        manifest.touch()
        (self.root / 'Cargo.lock').touch()
        package = {'manifest_path': str(manifest), 'name': 'fixture', 'version': '1', 'features': {'a': []}}
        self.executable(self.root / 'git', '#!/bin/sh\necho head\n')
        self.executable(self.root / 'rustc', '#!/bin/sh\necho host: linux\n')
        self.executable(self.root / 'cargo', "#!/bin/sh\ncase $1 in\n-V) echo cargo;;\n"
                        f"metadata) echo '{json.dumps({'packages': [package]})}';;\n*) exit 1;; esac\n")
        supervisors = ['bash-supervisor', 'interactive-supervisor']
        self.executable(self.debug / 'rustx-code-mode-worker', 'worker')
        for suite, names in [('members', []), ('supervisor', supervisors),
                             ('client', [*supervisors, 'rustx-execution-client'])]:
            path = self.debug / suite / 'test'
            staged = {n: self.executable(path.with_name(n), f'{suite}:{n}') for n in names}
            for name in names:
                self.executable(self.debug / name, f'{suite}:{name}')
            row = {'reason': 'compiler-artifact', 'manifest_path': str(manifest), 'features': ['a'],
                   'profile': {'test': True, 'opt_level': '0', 'debug_assertions': True,
                               'overflow_checks': True, 'debuginfo': 'line-tables-only'},
                   'target': {'name': 'ipc' if suite == 'members' else suite},
                   'executable': str(path), 'filenames': [str(path)], 'rustx_sha256': self.executable(path, HARNESS)}
            end = {'reason': 'build-finished', 'success': True, 'rustx_head': 'head',
                   'rustx_binaries': staged, 'rustx_command': COMMAND.split()}
            (self.temp / f'{suite}.json').write_text(json.dumps(row) + '\n' + json.dumps(end))

    def cli(self, *args, success=True):
        result = subprocess.run([sys.executable, CLI, *args], cwd=self.root, env=self.env,
                                text=True, capture_output=True)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout

    def test_pack_and_run(self):
        self.cli('pack', self.temp)
        paths = (self.temp / 'members-pack/paths').read_text().splitlines()
        self.assertEqual(set(paths), {str(p.relative_to(self.root)) for p in self.debug.rglob('*') if p.is_file()})
        for suite in ('members', 'client', 'supervisor'):
            self.env['RUSTX_MEMBER_SUITE'] = suite
            output = self.cli('--', *COMMAND.split())
            self.assertIn('test one ... ok', output)
            self.assertEqual(output, (self.temp / f'{suite}.log').read_text())

    def test_conflicting_supervisors_cannot_share_a_directory(self):
        source = self.temp / 'supervisor.json'
        row, end = map(json.loads, source.read_text().splitlines())
        path = self.debug / 'client/supervisor-test'
        (self.debug / 'supervisor/test').rename(path)
        row.update(executable=str(path), filenames=[str(path)])
        source.write_text(json.dumps(row) + '\n' + json.dumps(end))
        self.cli('pack', self.temp, success=False)

    def test_rejects_changed_inputs_before_execution(self):
        self.cli('pack', self.temp)
        self.cli('--', *COMMAND.split(), '--lib', success=False)
        for path in [self.root / 'Cargo.lock', self.temp / 'members.json',
                     self.debug / 'members/test', self.debug / 'client/bash-supervisor',
                     self.debug / 'rustx-execution-client', self.debug / 'rustx-code-mode-worker']:
            original = path.read_text()
            path.write_text(original + 'x')
            self.cli('--', *COMMAND.split(), success=False)
            path.write_text(original)
        self.assertFalse((self.temp / 'members.log').exists())

    def test_rejects_stale_or_incompatible_receipt(self):
        source = self.temp / 'members.json'
        original = source.read_text()
        for field in ('"head"', '"line-tables-only"', '"a"'):
            source.write_text(original.replace(field, '"bad"'))
            self.cli('pack', self.temp, success=False)

    def replace_harness(self, body):
        source = self.temp / 'members.json'
        row, end = map(json.loads, source.read_text().splitlines())
        row['rustx_sha256'] = self.executable(self.debug / 'members/test', body)
        source.write_text(json.dumps(row) + '\n' + json.dumps(end))
        self.cli('pack', self.temp)

    def test_empty_target_requires_a_successful_run(self):
        self.replace_harness('''#!/bin/sh
[ "$1" = --list ] && exit 0
echo 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;'
''')
        self.assertIn('0 passed', self.cli('--', *COMMAND.split()))
        self.replace_harness('#!/bin/sh\nexit 0\n')
        self.cli('--', *COMMAND.split(), success=False)

    def test_checks_test_ids_even_on_successful_exit(self):
        for replacement in ('other', 'one ... ok\ntest one'):
            self.replace_harness(HARNESS.replace('one ... ok', replacement + ' ... ok'))
            self.cli('--', *COMMAND.split(), success=False)


if __name__ == '__main__':
    unittest.main()
