"""Pack FULL member test executables or run one verified suite without rebuilding."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys

from rust_test_shards import TEST_LINE, checked_binaries, native_identity, receipt, sha256_file

SUPERVISORS = {'bash-supervisor', 'interactive-supervisor'}
STAGED = {'members': set(), 'supervisor': SUPERVISORS,
          'client': SUPERVISORS | {'rustx-execution-client'}}
PROFILE = {'test': True, 'opt_level': '0', 'debug_assertions': True,
           'overflow_checks': True, 'debuginfo': 'line-tables-only'}


def inventory(temp):
    root = Path.cwd()
    debug = root / 'target/debug'
    identity = native_identity(root)
    metadata = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--locked', '--no-deps', '--format-version=1']))
    packages = {p['manifest_path']: p for p in metadata['packages']}
    suites, files, runs = {}, {}, {}
    for suite, required in STAGED.items():
        source = temp / f'{suite}.json'
        rows, build = receipt(source, identity['git_head'])
        staged = build['rustx_binaries']
        args = build['rustx_command']
        if (args[:2] != ['cargo', 'test'] or '--all-features' not in args
                or any(a in ('--', '--no-run', '--release') or a.startswith('--profile') for a in args)):
            raise ValueError(f'invalid member command for {suite}')
        if not rows or staged.keys() != required:
            raise ValueError(f'incomplete {suite} receipt')
        suites[suite] = {'args': args, 'receipt': sha256_file(source)}
        runs[suite] = []
        if suite == 'client':
            files.update({debug / name: digest for name, digest in staged.items()})
        for row in rows:
            package = packages[row['manifest_path']]
            path = Path(row['executable'])
            path.relative_to(debug)
            if (path.parent == debug or path.name in required or path in files
                    or str(path) not in row['filenames'] or row['profile'] != PROFILE
                    or sorted(row['features']) != sorted(package['features'])):
                raise ValueError(f'incompatible test artifact {path}')
            files[path] = row['rustx_sha256']
            for name, digest in staged.items():
                companion = path.with_name(name)
                if files.setdefault(companion, digest) != digest:
                    raise ValueError(f'incompatible companions share {companion}')
            # env!("CARGO_BIN_EXE_...") embeds the ordinary debug binary in integration tests.
            if suite == 'members' and row['target']['name'] == 'ipc':
                worker = debug / 'rustx-code-mode-worker'
                files[worker] = sha256_file(worker)
            runs[suite].append((path, package))
    hashes = {}
    for path, digest in files.items():
        if path.resolve() != path or re.search(r'[\r\n\\]', str(path)):
            raise ValueError(f'unsafe archive path {path}')
        hashes[str(path.relative_to(root))] = digest
    checked_binaries(root, hashes)
    return {'identity': identity, 'suites': suites, 'sha256': hashes}, runs


def run(path, package, log):
    cwd = Path(package['manifest_path']).parent
    env = dict(os.environ, CARGO_MANIFEST_DIR=str(cwd), CARGO_PKG_NAME=package['name'],
               CARGO_PKG_VERSION=package['version'], PWD=str(cwd))

    def listed(*flags):
        output = subprocess.check_output([path, '--list', '--format', 'terse', *flags],
                                         cwd=cwd, env=env, text=True)
        lines = output.splitlines()
        names = {line.removesuffix(': test') for line in lines if line.endswith(': test')}
        if len(names) != len(lines):
            raise ValueError(f'invalid test list for {path}')
        return names

    tests, ignored = listed(), listed('--ignored')
    runnable = tests - ignored
    expected = f'test result: ok. {len(runnable)} passed; 0 failed; {len(ignored)} ignored; 0 measured; 0 filtered out;'
    passed = []
    summary = False
    with subprocess.Popen([path, '--format', 'pretty', '--color', 'never'], cwd=cwd, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) as process:
        for line in process.stdout:
            print(line, end='', flush=True)
            log.write(line)
            match = TEST_LINE.match(line)
            if match and match[2] == 'ok':
                passed.append(match[1])
            if line.startswith(expected):
                summary = True
    if process.returncode or not summary or not ignored <= tests or sorted(passed) != sorted(runnable):
        raise ValueError(f'failed or incomplete test execution for {path}')


def main(args):
    packing = len(args) == 2 and args[0] == 'pack'
    temp = Path(args[1] if packing else os.environ['RUNNER_TEMP'])
    directory = temp / 'members-pack'
    manifest = directory / 'manifest.json'
    inputs, runs = inventory(temp)
    if packing:
        directory.mkdir(exist_ok=True)
        (directory / 'paths').write_text(''.join(f'{p}\n' for p in sorted(inputs['sha256'])))
        manifest.write_text(json.dumps(inputs, indent=2))
        return
    suite = os.environ['RUSTX_MEMBER_SUITE']
    if inputs != json.loads(manifest.read_text()) or args != ['--', *inputs['suites'][suite]['args']]:
        raise ValueError('member manifest or command mismatch')
    with (temp / f'{suite}.log').open('w', buffering=1) as log:
        for path, package in runs[suite]:
            run(path, package, log)


if __name__ == '__main__':
    try:
        main(sys.argv[1:])
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f'member tests: {error}')
