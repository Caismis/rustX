"""Share the default-feature native helpers across the Linux FULL consumers."""

import argparse
from functools import cache
import json
from pathlib import Path

from formal_checks import ROOT
from prepare_native_tests import (COMPANION_PACKAGES, load_package_metadata, run_cargo_json,
                                  sha256_file, stage_binary_beside)
from rust_test_shards import checked_binaries, native_identity, receipt


@cache
def packages():
    return {name: sorted(load_package_metadata('cargo', [], name, ROOT)[3])
            for name in COMPANION_PACKAGES['rustx']}


def package_names():
    return {name for group in packages().values() for name in group}


def identity():
    return {**native_identity(ROOT), 'packages': packages(), 'features': [],
            'profile': {'test': False, 'opt_level': '0', 'debug_assertions': True,
                        'overflow_checks': True, 'debuginfo': 'line-tables-only'}}


def package(client_receipt, directory):
    inputs = identity()
    _, build = receipt(client_receipt, inputs['git_head'])
    staged = build['rustx_binaries']
    directory.mkdir()
    hashes = {}
    for package, names in inputs['packages'].items():
        rows = run_cargo_json(['cargo', 'build', '--bins', '--locked', '--profile=test',
                               '--message-format=json', '-p', package], ROOT)
        for name in names:
            row, = [r for r in rows if r.get('executable') and r['target']['name'] == name]
            path = Path(row['executable'])
            if (row['features'] != inputs['features'] or row['profile'] != inputs['profile']
                    or path.name != name or path.parent.name != 'debug' or name in hashes):
                raise ValueError(f'incompatible helper {name}')
            hashes[name] = sha256_file(path)
            if package in COMPANION_PACKAGES['rustx-execution-client']:
                if not row['fresh'] or hashes[name] != staged[name]:
                    raise ValueError(f'expected the already staged {name}')
                print(f'Reused {name} from the client build')
            stage_binary_beside(path, directory)
    (directory / 'manifest.json').write_text(json.dumps({'inputs': inputs, 'sha256': hashes}))


def install(directory, destinations):
    manifest = json.loads((directory / 'manifest.json').read_text())
    expected = identity()
    names = package_names()
    if manifest['inputs'] != expected or manifest['sha256'].keys() != names:
        raise ValueError('incompatible companion archive')
    checked_binaries(directory, manifest['sha256'])
    for dest in destinations:
        for name in names:
            stage_binary_beside(directory / name, dest)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--client-receipt', type=Path)
    source.add_argument('--inventory', type=Path)
    args = parser.parse_args()
    if args.client_receipt:
        package(args.client_receipt, args.directory)
    else:
        inventory = json.loads(args.inventory.read_text())
        if inventory['manifest']['git_head'] != native_identity(ROOT)['git_head']:
            parser.error('wrong shard revision')
        debug = Path('target/debug').resolve()
        destinations = {Path(p).resolve().parent for p in inventory['harnesses']}
        if not destinations or any(not path.is_relative_to(debug) for path in destinations):
            parser.error('unexpected harness destination')
        install(args.directory, destinations | {debug})
