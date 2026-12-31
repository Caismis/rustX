from collections import Counter
import json
import sys

from audit_controls import RESULTS, SIGNAL, index, load
from measure import save

DISPATCH = 'late_predecessor_close_preserves_successor_dispatch_and_confirmation'


def matrix():
    rows = []

    def compare(family, tool, complete, retained, *, kind='synthetic'):
        outcome = {(True, True): 'shared', (True, False): 'unique', (False, True): 'reverse',
                   (False, False): 'neither'}[bool(complete), bool(retained)]
        rows.append(dict(family=family, kind=kind, tool=tool, all=sorted(complete),
                         without=sorted(retained), outcome=outcome))

    client = json.loads((RESULTS.parent/'client/summary.json').read_text())
    for test in client['matrix']:
        if 'omit' not in test['cells']:
            continue
        observed = test['cells']
        assert all(cell['status'] in ('detect', 'miss') for cell in observed.values())
        all_ids = set(observed['combined']['failures'])
        fixed = set(observed['omit']['failures'])
        historical = test['family'] == '658'
        name = '#658' if historical else 'split UTF-8'
        compare(name + '/' + test['mode'], 'fast-check', all_ids, fixed,
                kind='historical' if historical else 'synthetic')
        assert rows[-1]['outcome'] == test['fastCheck']

    duplicates = [r for r in load('duplicate') if r['fault']]
    drawn = next(r['checks'] for r in duplicates if not r['omit'])
    fixed = next(r['checks'] for r in duplicates if r['omit'])
    compare('duplicate change', 'fast-check', drawn, fixed)
    controls = index(load('controls'))
    for name in ['image', 'charge']:
        native = controls[name+'-injected-1-native']['checks']
        failures = [k for k,v in native.items() if v == 'FAILED']
        proof = [controls[name+'-injected-1-proof']['obligation']]
        compare(name, 'Verus', proof + failures, failures)
        if name == 'image':
            compare(name, 'Proptest', proof + failures, proof)
    compare('child gate', 'Loom', [SIGNAL], [])
    compare('misprojected successor', 'protocol', [DISPATCH+' prefix 7'], [], kind='harness')
    durable = json.loads((RESULTS.parent/'durable/results.json').read_text())
    goal = load('history')['retention']['families']['366']
    assert sorted((r['state'], r['all_rc'], r['omit_rc']) for r in durable['trace']) == [(0,0,0)]*2 + [(366,1,0)]*2
    assert goal['score'] == 'A'
    native = goal['checks']['combined']
    compare('#366/retention', 'protocol', ['GoalLifecycle prefix 6', *native], native, kind='historical')
    compare('incomplete df byte', 'cargo-fuzz', ['incremental_utf8'], [], kind='scheduled control')
    summary = {}
    history = load('history')
    historical = {f'#{pr}/{mode}' for mode in ('retention', 'discovery')
                  for pr in history[mode]['families']}
    missing = {}
    for tool in sorted({r['tool'] for r in rows}):
        selected = [r for r in rows if r['tool'] == tool]
        counts = Counter(r['outcome'] for r in selected)
        summary[tool] = {key:counts[key] for key in ['shared', 'unique', 'reverse', 'neither']}
        missing[tool] = sorted(historical - {r['family'] for r in selected if r['kind'] == 'historical'})
    return dict(pairs=rows, countsBySelection=summary, historicalWithoutMatchedOmission=missing)


if __name__ == '__main__':
    report = matrix()
    if sys.argv[1:] == ['--record']:
        save(RESULTS/'omissions.json', report)
    assert report == load('omissions')
