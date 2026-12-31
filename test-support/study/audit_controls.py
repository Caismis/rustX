from collections import Counter
import json
from pathlib import Path
from statistics import median

from duplicate import audit as audit_duplicate
from measure import COMBINED
from search import TARGETS

HERE = Path(__file__).resolve().parent
RESULTS = HERE / 'results'
SIGNAL = 'signal::loom_parent_cancel_and_child_grant_share_one_gate'
IMAGE = 'intersection_takes_each_tighter_limit'
RESPONSE = 'exact_boundary_and_unterminated_frame_are_bounded_before_parsing'


def load(name):
    return json.loads((RESULTS / (name + '.json')).read_text())


def index(rows):
    indexed = {r['id']: r for r in rows}
    assert len(rows) == len(indexed)
    return indexed


def checkpoint():
    from checkpoint import ALWAYS, FIX, PARENT, REGRESSION
    cells = [r for r in load('checkpoint') if 'mode' in r]
    assert len(cells) == 20
    for rep in [1, 2]:
        for production in [FIX, PARENT]:
            for mode in ['qualify', 'discovery', 'retention']:
                block = [r for r in cells if (r['repetition'], r['production'], r['mode']) == (rep, production, mode)]
                assert len(block) == (1 if mode == 'qualify' else 2)
                for row in block:
                    ids = sorted(k.split('::')[-1] for k in row['results'])
                    if mode == 'qualify':
                        assert ids == ['study_header_has_retrievable_blocks']
                    else:
                        assert ids == sorted(ALWAYS + (REGRESSION if mode == 'retention' else []))
                    if production == PARENT and mode != 'discovery':
                        assert row['exit'] == 101 and len(row['diagnostics']) == (1 if mode == 'qualify' else 36)
                    else:
                        assert row['exit'] == 0 and set(row['results'].values()) == {'ok'}


def controls():
    rows = index(load('controls'))
    for rep in (1, 2):
        assert rows[f'dispatch-{rep}']['exit'] == 0
        assert rows[f'projection-{rep}-clean']['exit'] == 0
        bad = rows[f'projection-{rep}-injected']
        assert bad['capture'] == rows[f'projection-{rep}-clean']['capture']
        assert bad['exit'] == 1 and 'first unmatched prefix 7:' in str(bad['diagnostics'])
        for state in ('clean', 'injected'):
            fault = state == 'injected'
            gate = f'gate-{state}-{rep}'
            assert rows[gate+'-stage']['exit'] == rows[gate+'-native']['exit'] == 0
            assert len(rows[gate+'-native']['checks']) == 19
            loom = rows[gate+'-loom']
            assert set(loom['checks']) == {SIGNAL}
            assert loom['checks'][SIGNAL] in (('aborted', 'FAILED') if fault else ('ok',))
            assert loom['exit'] == (101 if fault else 0)
            assert ('Causality violation:' in str(loom['diagnostics'])) == fault
            for label, test in [('charge', RESPONSE), ('image', IMAGE)]:
                key = f'{label}-{state}-{rep}'
                results = rows[key+'-native']['checks']
                failures = [k.split('::')[-1] for k,v in results.items() if v == 'FAILED']
                assert failures == ([test] if fault else [])
                if label == 'image':
                    fixed = rows[key+'-fixed']
                    assert fixed['exit'] == 0 and len(fixed['checks']) == 10
                    assert fixed['checks'] == {k:v for k,v in results.items() if not k.endswith('::'+IMAGE)}
                proof = rows[key+'-proof']
                if fault:
                    file = 'images/budget.rs' if label == 'image' else 'adapter/response_budget.rs'
                    assert proof['obligation'].startswith('crates/rustx-types/src/model/'+file+':')
                    if label == 'image':
                        assert 'max_tokens: 1' in rows[key+'-native']['minimum']
                assert proof['exit'] == (101 if fault else 0)
                assert ('postcondition not satisfied' in str(proof['diagnostics'])) == fault
    for label in ('charge', 'image', 'gate'):
        assert len({frozenset(r['checks']) for name, r in rows.items()
                    if name.startswith(label+'-') and name.endswith('-native')}) == 1


def images():
    rows = index(load('images'))
    assert len(rows) == 12
    assert len({r['seed'] for r in rows.values() if 'seed' in r}) == 1
    for rep in (1, 2):
        for fault in (0, 1):
            draws, fixed, replay = [rows[f'image-{rep}-{fault}-{mode}'] for mode in ('draws', 'fixed', 'replay')]
            assert draws['source'] == fixed['source'] == replay['source']
            assert draws['checks'] == replay['checks']
            assert len(fixed['checks']) == 10 and set(fixed['checks'].values()) == {'ok'}
            assert fixed['checks'] == {k:v for k,v in draws['checks'].items() if not k.endswith('::'+IMAGE)}
            assert draws['exit'] == replay['exit'] == (101 if fault else 0)
            assert fixed['exit'] == 0
            if fault:
                assert draws['minimum'] == replay['minimum'] and draws['seed'] == replay['seed']


def mixed():
    rows = index(load('mixed'))
    for rep in (1, 2):
        for kind in ('node', 'browser'):
            all_runs, fixed = (rows[f'{rep}-{arm}-{kind}'] for arm in ('all', 'fixed'))
            assert all_runs['exit'] == fixed['exit'] == 0
            before, after = Counter(all_runs['checks']), Counter(fixed['checks'])
            assert after < before and (before - after).total() == 1
            removed, = before - after
            if kind == 'node':
                assert 'keeps keyboard selection' in removed
                assert all_runs['numbers'] == 545 and fixed['numbers'] == 33
            else:
                assert 'generated chat turns' in removed
                assert fixed['widths'] == ['390'] and all_runs['widths'][-5] == '390'
        assert rows[f'{rep}-fixed-node']['inputSha256'] == rows['1-fixed-node']['inputSha256']
        assert rows[f'{rep}-all-node']['inputSha256'] == rows['1-all-node']['inputSha256']


def fuzz():
    data = load('fuzz')
    assert data['revision'] == COMBINED and len(data['inputs']) == 11
    rows = index(data['runs'])
    for prefix in ('clean', 'injected'):
        assert rows[prefix+'-build']['exit'] == rows[prefix+'-native']['exit'] == 0
    assert len(rows['clean-native']['checks']) == 5
    assert sorted(rows['clean-native']['checks']) == sorted(rows['injected-native']['checks'])
    for rep in (1, 2):
        for target in TARGETS:
            base = f'{target}-{rep}'
            replay, search = rows[base+'-replay'], rows[base+'-search']
            assert replay['binary'] == search['binary'] == rows[target+'-1-replay']['binary']
            assert replay['exit'] == search['exit'] == 0
            assert {'-seed=757', '-max_len=4096', '-max_total_time=900'} <= set(search['command'])
            assert 'DONE ' in str(search['terminal'])
        control = f'incremental_utf8-{rep}-injected'
        assert rows[control+'-replay']['exit'] == 0
        search, minimum = rows[control+'-search'], rows[control+'-minimum']
        assert search['binary'] == rows[control+'-replay']['binary']
        assert search['exit'] == minimum['exit'] == 77 and minimum['inputHex'] == 'df'
        location, assertion, left, right = minimum['diagnostic']
        assert location in str(search['terminal']) and assertion == 'assertion `left == right` failed'
        assert left.strip() == 'left: ""' and right.strip() == 'right: "�"'
    for stage in ('replay', 'search'):
        seconds = [sum(rows[f'{t}-{rep}-{stage}']['seconds'] for t in TARGETS) for rep in (1,2)]
        print(stage, seconds, 'median process minutes', round(median(seconds)/60, 3))


if __name__ == '__main__':
    audit_duplicate(load('duplicate'))
    for audit in (checkpoint, controls, images, mixed, fuzz):
        audit()
        print(audit.__name__, 'OK')
