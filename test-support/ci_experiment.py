"""Create a dispatch-only CI revision in a disposable worktree for one cold/warm pair."""

import argparse
from pathlib import Path
import random
import re
import subprocess

BASE = '6f193671deea43714baa1dfd18e7db1ef6e2543a'
UPSTREAM = '7d35c999eb1da94c9ab6012c8823935a769867e4'
EXPANDED = '0802e2324eb0f6ac6b5df706073d13fb392e617c'
WATCHER = 'crates/execution-client/src/watch/config.rs'
FIXTURES = (
    'tests/scripted/app_server/source_repair.rs', 'tests/scripted/app_server/transports.rs',
    'src/tools/mcp/fixture.rs', 'src/tools/native/conversation_search_tests.rs',
)
SHARED = (
    'web-console/test/e2e/chat.spec.ts', 'web-console/test/e2e/integrations.spec.ts',
    'web-console/test/e2e/workspace-picker.spec.ts', 'web-console/test/fleet.test.tsx',
    'crates/execution-client/src/managed_python',
    'crates/execution-client/src/workspace_python/tests.rs',
    'crates/rustx-code-mode-worker/tests/ipc.rs',
    'src/runtime/subagent/registry/tests/inherited_names.rs',
    'src/runtime/subagent/registry/tests/settlement.rs',
)
WORKFLOW = Path('.github/workflows/ci.yml')
TEST = Path('.github/scripts/test_verification.py')


def order(count):
    rng = random.Random(757)
    return [rng.sample('AC', 2) for _ in range(count)]


def git(*args, cwd=None):
    return subprocess.check_output(['git', *args], cwd=cwd, text=True).strip()


def baseline(root, shared):
    # All arms start from the same production code and lockfiles.
    suites = [
        '.github', '.agents', 'docs/verification', 'test-support', 'tests', 'tui/test',
        *(f':!{path}' for path in FIXTURES),
        'examples/check_test_lanes.rs',
        'web-console/test/e2e/client-properties.spec.ts', 'web-console/test/file-observation-feed.test.ts',
        'web-console/test/projection-delta.test.ts', 'web-console/test/settings.test.tsx',
        'crates/confined-fs/src', 'crates/execution-protocol/src/transport.rs',
        'crates/execution-client/src/watch/config', WATCHER,
        'src/lib.rs', 'src/context/compaction/provenance_tests.rs',
        'src/local_runtime/session_runtime_manager/execution.rs',
        'crates/execution-server/src', 'crates/process-supervisor/src/output_text.rs',
        'crates/rustx-code-mode-protocol/tests', 'crates/rustx-durable/src',
        'crates/rustx-types/examples', 'crates/rustx-types/src/agent/state.rs',
        'crates/rustx-types/src/model/adapter/anthropic/wire.rs',
        'crates/rustx-types/src/tools/session_files/preview.rs', 'crates/text-edit/src/tests.rs',
        'src/local_runtime/session/uploads/tests.rs', 'src/runtime/auxiliary/executor_tests.rs',
        'src/runtime/permission/decision.rs', 'src/runtime/subagent/catalog.rs', 'src/tools/background.rs',
        'src/runtime/subagent/registry/tests/shared_workspace.rs',
        'src/runtime/workflow/scheduled/tests/durable.rs', 'src/tools/mcp/connection/catalog_tests.rs',
    ]
    git('restore', '--source', shared, '--staged', '--worktree', '--', *suites, cwd=root)
    for suffix in ['context/coverage', 'model/images/budget', 'goal_lifecycle']:
        name = f'crates/rustx-types/src/{suffix}.rs'
        path = root / name
        production, _ = path.read_text().split('\n#[cfg(test)]\nmod tests {')
        old = git('show', f'{shared}:{name}')
        tests = old[old.index('#[cfg(test)]'):] if '#[cfg(test)]' in old else ''
        path.write_text(production.rstrip() + ('\n\n' + tests if tests else '') + '\n')


def remove_full_verus(root):
    workflow = root / WORKFLOW
    text = workflow.read_text()
    start = text.index('  production-proofs:\n')
    end = text.index('  native-conformance:\n', start)
    workflow.write_text((text[:start] + text[end:]).replace('      - production-proofs\n', ''))
    planner = root / '.github/scripts/verification.py'
    planner.write_text(planner.read_text().replace('        "production-proofs": full,\n', ''))
    test = root / TEST
    test.write_text(test.read_text().replace('"production-proofs", ', '').replace(
        'self.assertIn("test-support/verify_verus.sh", jobs["production-proofs"])',
        'self.assertNotIn("production-proofs", jobs)'))


def adapt(root, key):
    path = root / WORKFLOW
    text = path.read_text()
    text = 'name: FULL comparison ' + key + '\n\non:\n' + text[text.index('  workflow_dispatch:'):]
    text = text.replace('name: Merge verification', 'name: Experimental verdict')
    text = text.replace('      - &boundary-cache\n        name:', '      - name:')
    text = text.replace('          shared-key:', f'          prefix-key: {key}\n          shared-key:')
    text = text.replace('          key: linux-x64-native-step-occt-',
                        f'          key: {key}-linux-x64-native-step-occt-')
    text = re.sub(r'(?m)^          save-if: (?:false|\$\{\{ .*\}\})$', '          save-if: true', text)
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
    parser.add_argument('--optimized', required=True)
    parser.add_argument('--series', default='757v2')
    args = parser.parse_args()
    if not re.fullmatch('[a-z0-9]+', args.series) or args.pair < 1:
        parser.error('expected an alphanumeric series and positive pair index')
    ref = git('rev-parse', '--verify', f'{args.optimized}^{{commit}}')
    if git('merge-base', BASE, ref) != BASE:
        parser.error(f'revision must include the shared Gate 0 baseline {BASE}')
    if git('merge-base', UPSTREAM, ref) != UPSTREAM:
        parser.error(f'revision must include the shared search changes {UPSTREAM}')
    shared = git('merge-tree', '--write-tree', BASE, UPSTREAM)
    key = f'{args.series}-{args.pair}-{args.arm.lower()}'
    root = args.worktree.resolve()
    git('worktree', 'add', '--detach', str(root), ref)
    if args.arm == 'A':
        baseline(root, shared)
    elif args.arm == 'B':
        git('restore', '--source', EXPANDED, '--staged', '--worktree', '--',
            WORKFLOW, '.github/scripts/verification.py', TEST, 'examples/check_test_lanes.rs',
            'test-support/prepare_native_tests.py', 'test-support/test_prepare_native_tests.py',
            'test-support/record_cargo_tests.py', 'test-support/rust_test_shards.py',
            'test-support/test_rust_test_shards.py',
            'test-support/member_tests.py', 'test-support/test_member_tests.py',
            'test-support/native_companions.py', 'test-support/trace_artifacts.py',
            'test-support/test_trace_artifacts.py', cwd=root)
        remove_full_verus(root)
    changed = git('diff', '--name-only', ref, '--', *FIXTURES, cwd=root)
    if changed:
        parser.error(f'unmatched optimized fixtures: {changed}')
    changed = git('diff', '--name-only', shared, '--', *SHARED, cwd=root)
    watcher = (root / WATCHER).read_text().strip()
    if args.arm != 'A':
        watcher = watcher.replace('mod tests {\n    mod histories;\n\n', 'mod tests {\n', 1)
    if watcher != git('show', f'{shared}:{WATCHER}'):
        parser.error('unmatched Gate 0 watcher regressions')
    if changed:
        parser.error(f'unmatched Gate 0 fixtures: {changed}')
    adapt(root, key)
    git('add', '-A', cwd=root)
    git('diff', '--cached', '--check', cwd=root)
    subprocess.run(['python3', '-B', '-m', 'unittest', 'discover', '-s', '.github/scripts'],
                   cwd=root, check=True)
    print('Order', order(args.pair)[-1], 'ref', f'experiment/{key}', 'source', ref)


if __name__ == '__main__':
    main()
