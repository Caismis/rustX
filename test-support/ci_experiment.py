"""Create a dispatch-only CI revision in a disposable worktree for one cold/warm pair."""

import argparse
from pathlib import Path
import random
import re
import subprocess

BASE = '32626e8efa20f8d1719b22b56aa52b41cdf11f7c'
EXPANDED = '0802e2324eb0f6ac6b5df706073d13fb392e617c'
MCP_FIX = '928fbc1d077c751867afa9fd9980a6709c181f3c'
WORKFLOW = Path('.github/workflows/ci.yml')
TEST = Path('.github/scripts/test_verification.py')


def order(count):
    rng = random.Random(757)
    return [rng.sample('ABC', 3) for _ in range(count)]


def git(*args, cwd=None):
    return subprocess.check_output(['git', *args], cwd=cwd, text=True).strip()


def baseline(root):
    # Keep B's production decisions, Cargo manifests and lockfiles in all three arms.
    suites = [
        '.github', '.agents', 'docs/verification', 'test-support', 'tests', 'tui/test',
        'web-console/test/e2e/client-properties.spec.ts', 'web-console/test/file-observation-feed.test.ts',
        'web-console/test/projection-delta.test.ts', 'web-console/test/settings.test.tsx',
        'crates/confined-fs/src', 'crates/execution-protocol/src/transport.rs',
        'crates/execution-server/src', 'crates/process-supervisor/src/output_text.rs',
        'crates/rustx-code-mode-protocol/tests', 'crates/rustx-durable/src',
        'crates/rustx-types/examples', 'crates/rustx-types/src/agent/state.rs',
        'crates/rustx-types/src/model/adapter/anthropic/wire.rs',
        'crates/rustx-types/src/tools/session_files/preview.rs', 'crates/text-edit/src/tests.rs',
        'src/local_runtime/session/uploads/tests.rs', 'src/runtime/auxiliary/executor_tests.rs',
        'src/runtime/permission/decision.rs', 'src/runtime/subagent/catalog.rs',
        'src/runtime/workflow/scheduled/tests/durable.rs', 'src/tools/mcp/connection/catalog_tests.rs',
    ]
    git('restore', '--source', BASE, '--staged', '--worktree', '--', *suites, cwd=root)
    for suffix in ['context/coverage', 'model/images/budget', 'goal_lifecycle']:
        name = f'crates/rustx-types/src/{suffix}.rs'
        path = root / name
        production, _ = path.read_text().split('\n#[cfg(test)]\nmod tests {')
        old = git('show', f'{BASE}:{name}')
        tests = old[old.index('#[cfg(test)]'):] if '#[cfg(test)]' in old else ''
        path.write_text(production.rstrip() + ('\n\n' + tests if tests else '') + '\n')
    # Use B's quality timeout because the shared optional vstd dependency enters all-features.
    path = root / WORKFLOW
    left, right = path.read_text().split('\n  quality:\n')
    path.write_text(left + '\n  quality:\n' + right.replace('timeout-minutes: 15', 'timeout-minutes: 25', 1))


def adapt(root, key):
    path = root / WORKFLOW
    text = path.read_text()
    text = 'name: FULL comparison ' + key + '\n\non:\n' + text[text.index('  workflow_dispatch:'):]
    text = text.replace('name: Merge verification', 'name: Experimental verdict')
    text = text.replace('          shared-key:', f'          prefix-key: {key}\n          shared-key:')
    text = re.sub(r'(?m)^          save-if: \$\{\{ .*$', '          save-if: true', text)
    path.write_text(text)
    test = root / TEST
    test.write_text(test.read_text().replace('types: [opened, synchronize, reopened, edited]',
                                             '  workflow_dispatch:').replace(
                                                 'name: Merge verification$', 'name: Experimental verdict$'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arm', choices='ABC')
    parser.add_argument('pair', type=int)
    parser.add_argument('worktree', type=Path)
    parser.add_argument('--optimized')
    parser.add_argument('--series', default='757v1')
    args = parser.parse_args()
    if not re.fullmatch('[a-z0-9]+', args.series) or args.pair < 1:
        parser.error('expected an alphanumeric series and positive pair index')
    ref = args.optimized if args.arm == 'C' else EXPANDED
    if not ref:
        parser.error('C requires --optimized REVISION')
    if args.arm == 'C':
        changed = git('diff', '--name-only', EXPANDED, ref, '--', '.', ':!.github/workflows/ci.yml',
                      ':!.github/scripts/verification.py', ':!.github/scripts/test_verification.py',
                      ':!test-support', ':!docs/verification', ':!tests/README.md')
        if changed:
            parser.error(f'optimized revision changes files outside verification: {changed}')
    key = f'{args.series}-{args.pair}-{args.arm.lower()}'
    root = args.worktree.resolve()
    git('worktree', 'add', '--detach', str(root), ref)
    if args.arm == 'A':
        baseline(root)
    mcp = 'web-console/test/e2e/integrations.spec.ts'
    git('restore', '--source', MCP_FIX, '--staged', '--worktree', '--', mcp, cwd=root)
    for source, path in ((EXPANDED, 'web-console/test/fleet.test.tsx'), (MCP_FIX, mcp)):
        if git('diff', '--name-only', source, '--', path, cwd=root):
            parser.error(f'unmatched test fixture: {path}')
    adapt(root, key)
    git('add', '-A', cwd=root)
    git('diff', '--cached', '--check', cwd=root)
    subprocess.run(['python3', '-B', '-m', 'unittest', 'discover', '-s', '.github/scripts'],
                   cwd=root, check=True)
    print('Order', order(args.pair)[-1], 'ref', f'experiment/{key}', 'source', ref)


if __name__ == '__main__':
    main()
