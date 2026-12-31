import json
from pathlib import Path
from random import Random
import subprocess
import sys

from measure import COMBINED, digest, measure, save

FEED = 'delivers ordered changes and retirement'
SOURCE = 'web-console/src/workspaces/file-observation.ts'
SUITE = 'web-console/test/file-observation-feed.test.ts'


def audit(rows):
    assert len(rows) == 8
    for rep in (1, 2):
        for fault in (False, True):
            all_tests, fixed = [next(r for r in rows if (r['rep'], r['fault'], r['omit']) == (rep, fault, omit))
                                for omit in (False, True)]
            assert all_tests['source'] == fixed['source']
            assert all_tests['suite'] == fixed['suite']
            assert len(all_tests['checks']) == 3 and len(fixed['checks']) == 2
            assert {k: v for k,v in all_tests['checks'].items() if FEED not in k} == fixed['checks']
            for row in (all_tests, fixed):
                assert set(row['checks'].values()) == ({'failed'} if fault else {'passed'})
                assert row['exit'] == int(fault)
            if fault:
                assert 'Counterexample:' in all_tests['diagnostic'] and 'file-界' in all_tests['diagnostic']
                assert 'Counterexample:' not in fixed['diagnostic']


def run(root, out):
    source = root / SOURCE
    original = source.read_text()
    for file in (SOURCE, SUITE):
        assert (root/file).read_bytes() == subprocess.check_output(['git', 'show', f'{COMBINED}:{file}'])
    before = "if (event.kind === 'changed') record.changed();"
    assert original.count(before) == 1
    changed = original.replace(before, "if (event.kind === 'changed') { record.changed(); record.changed(); }")
    rng = Random(757)
    rows = []
    try:
        for rep in (1, 2):
            for fault in rng.sample([True, False], 2):
                source.write_text(changed if fault else original)
                for omit in rng.sample([True, False], 2):
                    name = f'duplicate-{rep}-{int(fault)}-{int(omit)}'
                    path = out / (name + '.json')
                    command = ['node', 'node_modules/vitest/vitest.mjs', 'run', 'test/file-observation-feed.test.ts',
                               '--maxWorkers=1', '--no-cache', '--reporter=json', '--outputFile='+str(path)]
                    if omit:
                        command += ['-t', f'^(?!.*{FEED})']
                    row, _ = measure(root/'web-console', out, name, command, RUSTX_FC_SEED='757', RUSTX_FC_SCALE='1')
                    suite, = json.loads(path.read_text())['testResults']
                    checks = [c for c in suite['assertionResults'] if c['status'] != 'skipped']
                    row['command'][7] = '--outputFile=$OUT/'+path.name
                    row.update(rep=rep, fault=fault, omit=omit, source=digest(source), suite=digest(root/SUITE),
                               checks={c['fullName']:c['status'] for c in checks},
                               diagnostic='\n'.join(line for c in checks for msg in c['failureMessages']
                                   for line in msg.splitlines() if 'Counterexample:' in line or 'seed:' in line))
                    rows.append(row)
                    save(out/'duplicate.json', rows)
    finally:
        source.write_text(original)
    audit(rows)


if __name__ == '__main__':
    run(*(Path(p).resolve() for p in sys.argv[1:]))
