"""Package a prepared native library test and verify trace inputs before replay."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess

from formal_checks import ROOT
from native_companions import install, package_names
from prepare_native_tests import sha256_file, stage_binary_beside
from rust_test_shards import native_identity, receipt as read_receipt
from verify_lifecycles import CASES, PACKAGES

TESTS = {
    'AgentLoop': [
        'scripted_suites::agent::lifecycle::parallel_tool_results_commit_in_canonical_call_order',
        'scripted_suites::agent::retry::transient_and_overflow_recovery_share_ordinal_and_budgets',
        'scripted_suites::agent::retry::cancellation_at_retry_start_frontier_uses_normal_arbitration',
    ],
    'FleetLanes': ['boundary_suites::fleet::fleet_workers_confirm_delivery_after_unavailable_lookup'],
    'BackgroundJob': [
        'tools::background::tests::first_publication_failure_is_retried_by_the_production_runner',
        'tools::background::tests::exhausted_publication_budget_retains_candidate_and_reports_failure',
    ],
    'GoalLifecycle': [
        'boundary_suites::durable::process_death::conformance::goal350_process_death_after_adoption_interrupt_pauses_without_refund',
    ],
    'ExecutionTransport': ['tests::' + test for test in CASES['ExecutionTransport'][1]],
}
PACKAGES_BY_ROLE = {'root': 'rustx', 'member': PACKAGES['ExecutionTransport']}


def role_for(model):
    return 'member' if model == 'ExecutionTransport' else 'root'


def test_ids(role):
    return [test for model in TESTS if role_for(model) == role for test in TESTS[model]]


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def workspace():
    return json.loads(output('cargo', 'metadata', '--locked', '--no-deps', '--format-version=1'))


def expected(role, metadata):
    packages = {p['name']: p for p in metadata['packages']}
    package = packages[PACKAGES_BY_ROLE[role]]
    lib, = [t for t in package['targets'] if t['kind'] == ['lib']]
    binaries = [t['name'] for t in package['targets'] if t['kind'] == ['bin']]
    return {
        **native_identity(ROOT),
        'package': package['name'], 'lib': lib['name'], 'features': sorted(package['features']),
        'profile': {'test': True, 'opt_level': '0', 'debug_assertions': True,
                    'overflow_checks': True, 'debuginfo': 'line-tables-only'},
        'tests': test_ids(role),
        'binaries': sorted(binaries),
    }


def executable_hash(path):
    if path.is_symlink() or not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f'missing or invalid executable {path}')
    return sha256_file(path)


def check_ids(path, tests):
    listing = output(path.resolve(), '--list', '--format=terse').splitlines()
    for test in tests:
        if listing.count(f'{test}: test') != 1:
            raise ValueError(f'missing or duplicate trace test {test}')


def package_trace(role, receipt, directory):
    overrides = {k: v for k, v in os.environ.items() if k.startswith('CARGO_PROFILE_')}
    if overrides:
        raise ValueError(f'unexpected Cargo profile overrides {overrides}')
    metadata = workspace()
    inputs = expected(role, metadata)
    package, = [p for p in metadata['packages'] if p['name'] == inputs['package']]
    rows, build = read_receipt(receipt, inputs['git_head'])
    binaries = build['rustx_binaries']
    if sorted(binaries) != inputs['binaries']:
        raise ValueError('wrong companion inventory')
    row, = [r for r in rows if r['package_id'] == package['id'] and r['target']['kind'] == ['lib']]
    if (row['manifest_path'] != package['manifest_path'] or row['target'] not in package['targets']
            or sorted(row['features']) != inputs['features'] or row['profile'] != inputs['profile']):
        raise ValueError(f'incompatible {role} library receipt')
    harness = Path(row['executable'])
    debug = Path(metadata['target_directory']) / 'debug'
    # Cargo 1.100 writes each host test to debug/build/<package>/<hash>/out.
    build_dir = harness.parent.parent
    if (str(harness) not in row['filenames'] or build_dir.parent != debug / 'build' / package['name']
            or harness != build_dir / 'out' / f"{inputs['lib']}-{build_dir.name}"
            or executable_hash(harness) != row['rustx_sha256']):
        raise ValueError(f'stale or foreign test executable {harness}')
    fingerprint = build_dir / 'fingerprint' / f"test-lib-{inputs['lib']}.json"
    build = json.loads(fingerprint.read_text())
    flags = (os.environ['CARGO_ENCODED_RUSTFLAGS'].split('\x1f') if os.getenv('CARGO_ENCODED_RUSTFLAGS')
             else os.getenv('RUSTFLAGS', '').split())
    if build['compile_kind'] != 0 or build['rustflags'] != flags:
        raise ValueError('incompatible Cargo target or rustflags')
    check_ids(harness, inputs['tests'])
    hashes = {'harness': row['rustx_sha256'], **binaries}
    directory.mkdir(parents=True, exist_ok=True)
    if directory.is_symlink() or any(directory.iterdir()):
        raise ValueError(f'expected empty output directory {directory}')
    for name, digest in hashes.items():
        source = harness if name == 'harness' else harness.parent / name
        if source.is_symlink() or not source.is_file() or not os.access(source, os.X_OK):
            raise ValueError(f'invalid staged executable {source}')
        if name == 'harness':
            shutil.copy2(source, directory / name)
        else:
            stage_binary_beside(source, directory)
        if executable_hash(directory / name) != digest:
            raise ValueError(f'incompatible staged executable {source}')
    (directory / 'manifest.json').write_text(json.dumps({'inputs': inputs, 'sha256': hashes}, indent=2))


def prepared_harnesses(parent):
    metadata = workspace()
    harnesses = {}
    for role in PACKAGES_BY_ROLE:
        directory = parent / role
        inputs = expected(role, metadata)
        names = {'harness', *inputs['binaries']}
        installed = package_names() if role == 'root' else set()
        contents = {p.name for p in directory.iterdir()}
        if directory.is_symlink() or contents - installed != names | {'manifest.json'}:
            raise ValueError(f'invalid {role} trace inventory')
        manifest_path = directory / 'manifest.json'
        if manifest_path.is_symlink() or not manifest_path.is_file():
            raise ValueError(f'invalid {role} trace manifest')
        manifest = json.loads(manifest_path.read_text())
        if manifest['inputs'] != inputs:
            raise ValueError(f'incompatible {role} trace inputs')
        if manifest['sha256'] != {name: executable_hash(directory / name) for name in names}:
            raise ValueError(f'invalid {role} trace checksums')
        harnesses[role] = directory / 'harness'
    install(parent / 'helpers', [parent / 'root'])
    for role, harness in harnesses.items():
        check_ids(harness, test_ids(role))
    return harnesses


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('role', choices=PACKAGES_BY_ROLE)
    parser.add_argument('receipt', type=Path)
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    package_trace(args.role, args.receipt, args.directory)
