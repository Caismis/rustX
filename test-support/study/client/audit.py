"""Verify the recorded schedules, witnesses, omissions and repeated signatures offline."""
import hashlib
import json
from pathlib import Path
from statistics import median
import subprocess as sp
import tempfile

from run import (ALL, BASE, COMMON, FEED, FIX, OLD, PIPE, PROPERTY, REQUEST, ROOT, RUST,
                 adapt_rust, between, digest, feed_test, git, schedule, save)

HERE = Path(__file__).resolve().parent
GENERATED = 'file-observation-feed.test.ts delivers ordered changes and retirement across UTF-8 partitions through the buffer limit'
RETRY = 'request-lifetime.test.ts keeps initialization retry available while multiple Sessions detach'
CAPACITY = 'Client control capacity reached'


def load(name):
    return json.loads((HERE / (name + '.json')).read_text())


def provenance():
    env = load('environment')
    for name, sha in env['sources'].items():
        assert digest((HERE / name).read_bytes()) == sha, name
    assert digest((HERE.parent / 'runtime/focus.py').read_bytes()) == env['focus']
    for rev, sha in env['commits'].items():
        assert git('rev-parse', rev) == sha

    def blob(rev, path):
        return sp.check_output(['git', 'show', rev+':'+path], cwd=ROOT)

    assert env['commonProduction'] == git('rev-parse', BASE+'^{tree}')
    for path, sha in env['reviewedBlobs'].items():
        assert git('rev-parse', ALL+':'+path) == sha
    faulty = {}
    for family, path in [('658', PIPE), ('synthetic', FEED), ('718', RUST)]:
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / path
            file.parent.mkdir(parents=True)
            file.write_bytes(blob(BASE, path))
            sp.run(['git', 'apply', '--no-index', HERE / (family+'.patch')], cwd=tmp, check=True)
            faulty[path] = file.read_bytes()
    for rev, row in load('web-setup').items():
        source = BASE if rev == ALL else rev
        assert row['rev'] == env['commits'][rev] and row['production'] == env['commits'][source]
        for project, sha in row['locks'].items():
            assert digest(blob(rev if project == 'web-console' else source, project+'/pnpm-lock.yaml')) == sha
    request = 'web-console/'+REQUEST
    assert blob(ALL, request).replace(b'app-server/v106', b'app-server/v104') == blob(BASE, request)
    original = blob(BASE, request).decode()
    withheld = original.replace(between(original, "it('keeps initialization retry", "it('T20 six ordinary"), '')
    property_path = 'web-console/'+PROPERTY
    reviewed = blob(ALL, property_path).decode()
    clean = {path: digest(blob(BASE, path)) for path in (PIPE, FEED)}
    for row in load('web')['runs']:
        text = withheld if row['mode']=='discovery' and row['family']=='658' else original
        assert row['hashes'][request] == digest(text.encode())
        if row['arm'] != 'baseline':
            assert row['hashes'][property_path] == digest(feed_test(reviewed, row['arm']).encode())
        for family, path in [('658', PIPE), ('synthetic', FEED)]:
            injected = row['fault'] and row['family'] == family
            assert row['hashes'][path] == (digest(faulty[path]) if injected else clean[path])
    builds = load('rust-setup')
    for name, row in builds.items():
        rev, state = name.split('-')
        assert env['commits'][rev] == row['rev']
        assert digest(blob(rev, 'Cargo.lock')) == row['lock']
        source = faulty[RUST] if state == 'fault' else blob(rev, RUST)
        assert digest(source) == row['source']
        assert digest(adapt_rust(rev, source.decode()).encode()) == row['adapted']
    assert builds[BASE+'-clean']['focus'] == builds[BASE+'-fault']['focus']


def qualify():
    web, rust = load('web-setup'), load('rust-setup')
    for rev, expected in [('8e07ae251', [1,1]), ('8092a9e80', [0,0]), (BASE,[0,0,1,1]), (ALL,[0,0])]:
        rows = web[rev]['qualification']
        assert [row['exit'] for row in rows] == expected
        for row in rows:
            assert list(row['tests'].values()) == ['passed', 'failed' if row['exit'] else 'passed']
            assert (CAPACITY in row['log']) == bool(row['exit'])
    for name, failed in [('765c11f76-clean', True), ('5f22d6118-clean', False),
                         (BASE+'-fault', True), (BASE+'-clean', False)]:
        rows = rust[name]['qualification']
        assert len(rows) == 2
        for row in rows:
            assert list(row['tests'].values()) == ['FAILED' if failed else 'ok']
            assert row['exit'] == (101 if failed else 0)
            if failed:
                assert 'fresh read after expired page' in row['log'] and 'NotConnected' in row['log']
    replay = load('reproducer')
    assert [row['exit'] for row in replay] == [0, 1]
    assert [list(row['tests'].values()) for row in replay] == [['passed'], ['failed']]
    assert 'AssertionError: expected { ready: false' in replay[1]['log']
    controls = load('partition')
    assert [row['exit'] for row in controls] == [0,1,0,1]
    for row in controls:
        assert list(row['tests'].values()) == ['passed', 'failed' if row['exit'] else 'passed']


def inventory(data, row):
    ids = data['inventories'][row['inventory']]
    assert len(ids) == len(set(ids)) == row.get('total', len(ids))
    assert not any('witness' in name for name in ids)
    return set(ids)


def web_inventory(data):
    records = data['runs']
    reference = next(row for row in records if row['arm']=='baseline' and row['mode']=='retention')
    request = inventory(data, reference)
    assert RETRY in request and len(request) == 38
    fixed = {name for name in inventory(data, next(r for r in records if r['arm']=='omit')) if name.startswith('file-observation-feed.')}
    assert len(fixed) == 2 and GENERATED not in fixed
    assert len({r['fixed'] for r in records if r['arm'] != 'baseline'}) == 1
    assert len({r['inputs'] for r in records if r.get('draws') == 64}) == 1
    assert len({r['inputs'] for r in records if r['arm']=='combined' and r['family']=='synthetic' and r['fault']}) == 1
    pairs = []
    for row in records:
        ids = inventory(data, row)
        withheld = row['mode']=='discovery' and row['family']=='658'
        expected = request - ({RETRY} if withheld else set())
        if row['arm'] != 'baseline':
            expected |= fixed
        if row['arm'] == 'combined':
            expected.add(GENERATED)
            draws = (HERE / (row['inputs']+'.jsonl')).read_bytes()
            assert hashlib.sha256(draws).hexdigest() == row['inputs']
            assert len(draws.splitlines()) == row['draws']
            if not (row['family']=='synthetic' and row['fault']):
                assert row['draws'] == 64
            other, = [r for r in records if r['arm']=='omit' and all(r[k]==row[k] for k in ('family','rep','fault','mode'))]
            assert inventory(data, other) == ids - {GENERATED}
            pairs.append(dict(run=records.index(row), without=records.index(other), removed=row['inputs'], attempts=row['draws']))
        else:
            assert 'draws' not in row
        assert row['exit'] in (0, 1) and set(row['exceptions'].values()) <= {'failed'}
        assert ids == expected
        for path in [PIPE, FEED, 'web-console/'+REQUEST]:
            assert len({r['hashes'][path] for r in records if all(r[k]==row[k] for k in ('family','fault','mode'))}) == 1
    return dict(removedID=GENERATED, retainedFixed=sorted(fixed), pairs=pairs)


def outcome(row):
    if row['exit'] == 0 and not row['exceptions']:
        return 'pass'
    failed = set(row['exceptions'])
    if row['fault'] and row['family']=='658' and failed == {RETRY} and CAPACITY in row['log']:
        return 'detect'
    if (row['fault'] and row['family']=='synthetic' and failed == {GENERATED}
            and 'Counterexample: [["file-界","file-界","file-界"],false,[648164611]]' in row['log']):
        return 'detect'
    if row['fault'] and row['family']=='718' and failed:
        for name in failed:
            selector = name.split('::')[-1]
            if selector not in FIX:
                return 'unresolved'
            diagnostic = row['log'].partition(f'---- {name} stdout ----')[2].split('\n---- ', 1)[0]
            if 'NotConnected' not in diagnostic:
                return 'unresolved'
        if any(name.endswith(FIX[0]) for name in failed):
            return 'detect'
    return 'unresolved'


def audit():
    provenance()
    qualify()
    web, rust = load('web'), load('rust')
    for kind, data in [('web',web), ('rust',rust)]:
        for row, cell in zip(data['runs'], schedule(kind), strict=True):
            assert all(row[k]==v for k,v in cell.items())
            ids = inventory(data, row)
            assert set(row['exceptions']) <= ids
            assert digest(json.dumps(sorted(ids)).encode())[:16] == row['inventory']
            if row['fault']:
                patch = digest((HERE / (cell['family']+'.patch')).read_bytes())
                assert (load('rust-setup')[row['build']] if kind == 'rust' else row)['patch'] == patch
            if kind == 'rust':
                assert row['build'] == BASE + ('-fault' if row['fault'] else '-clean')
                selected = COMMON + (FIX if cell['mode']=='retention' else [OLD])
                assert ids == {'local_runtime::session_runtime_manager::execution::tests::'+s for s in selected}
                assert f'running {len(ids)} tests' in row['log'] and '0 ignored' in row['log']
    result = {'qualification':'confirmed', 'fastCheck':web_inventory(web), 'matrix':[], 'historical':{}}
    for mode in ['retention','discovery']:
        counts = dict.fromkeys('ABCD', 0)
        for family in ['658','718','synthetic']:
            cells = {}
            data = rust if family=='718' else web
            for arm in ['baseline','combined'] + ([] if family=='718' else ['omit']):
                rows = [r for r in data['runs'] if (r['mode'],r['family'],r['arm'])==(mode,family,arm)]
                clean = [r for r in rows if not r['fault']]
                faulty = [r for r in rows if r['fault']]
                status = 'unresolved'
                if all(outcome(r)=='pass' for r in clean):
                    if all(outcome(r)=='pass' for r in faulty):
                        status = 'miss'
                    elif all(outcome(r)=='detect' for r in faulty) and faulty[0]['exceptions']==faulty[1]['exceptions']:
                        status = 'detect'
                cells[arm] = dict(status=status, failures=sorted(faulty[0]['exceptions']),
                                  medianSeconds={k:median(r['seconds'] for r in rr) for k,rr in [('clean',clean),('fault',faulty)]},
                                  runnerMinutes=round(sum(r['seconds'] for r in rows)/60,5), peakKiB=max(r['peakKiB'] for r in rows))
            b, c = cells['baseline']['status'], cells['combined']['status']
            score = {('detect','detect'):'A',('detect','miss'):'B',('miss','detect'):'C',('miss','miss'):'D'}.get((b,c))
            if family!='synthetic' and score:
                counts[score] += 1
            marginal = None if family=='718' else {('detect','detect'):'shared',('detect','miss'):'unique',('miss','detect'):'reverse',('miss','miss'):'neither'}.get((c,cells['omit']['status']), 'missing')
            result['matrix'].append(dict(family=family,mode=mode,cells=cells,score=score,fastCheck=marginal))
        a,b,c,d = counts.values()
        result['historical'][mode] = counts | dict(attempted=2, retention=a/(a+b) if a+b else None,
                                                   detection=(a+c)/(a+b+c+d) if a+b+c+d else None)
    save('summary.json',result)


if __name__ == '__main__':
    audit()
