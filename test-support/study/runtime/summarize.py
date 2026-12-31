"""Verify the saved commands and aggregate public runtime families."""
from collections import Counter
import json
from hashlib import sha256
from random import Random
from statistics import median

from ports import UPSTREAM, catalog, prepare
from run import BASE, HEAD, git, historical, source
from score import ARMS, FIX, HERE, MODES, OUT, SIDES, binary, classify, evaluate, qualified, save, select, sha


def verify(pr):
    data = json.loads((HERE/f'{pr}.json').read_text())
    assert data['plan'] == sha(HERE/'plan.md')
    assert source('614a979c0', 'test-support/study/runtime/plan.md') == (HERE/'plan.md').read_text()
    assert data['merge'] in git('rev-list', '--first-parent', BASE).splitlines()
    assert git('rev-parse', data['merge']+'^') == data['parent'] == git('rev-parse', data['fix']+'^')
    assert data['patch'] == sha(HERE/f'{pr}.patch')
    runner = OUT/'original' if data['combined'] != git('rev-parse', HEAD) else HERE
    for name, digest in data['runner'].items():
        assert sha(runner/name) == digest
    for name, digest in data['focus'].items():
        assert sha(OUT/name) == digest
    for key, build in data['builds'].items():
        if 'binary' in build:
            assert sha(OUT/(key+'-list.log')) == build['list_sha256']
            if (OUT/key).exists():
                assert sha(OUT/key) == build['binary']
        else:
            assert build['exit'] and not data['qualified']
        for step in [build] + [v for k, v in build.items() if k.startswith('w')]:
            assert sha(OUT/(step['key']+'.log')) == step['log_sha256']
    assert data['qualified'] == qualified(pr, data['builds'])
    if data['qualified']:
        rng = Random(data['seed'])
        expected = []
        for mode in MODES:
            for rep in (1, 2):
                sides, arms = rng.sample(SIDES, 2), rng.sample(ARMS, 2)
                expected.extend((mode, arm, side, rep) for side in sides for arm in arms)
        for run in data['runs']:
            assert expected.pop(0) == (run['mode'], run['arm'], run['side'], run['rep'])
            path = OUT/(run['key']+'.log')
            assert sha(path) == run['log_sha256']
            ids = data['inventory'][run['mode']+'-'+run['arm']]
            assert run['binary'] == binary(pr, run['mode'], run['side'])
            assert ids == select(run['binary'], pr, run['mode'], run['arm'])
            verdict, actual = evaluate(path.read_text(), run['exit'], ids)
            assert verdict == run['verdict'] and len(actual) == run['actual_count']
            assert [n for n, v in actual.items() if v == 'FAILED'] == run['failed']
        assert not expected
        assert data['outcome'] == {mode: classify(data['runs'], mode) for mode in MODES}
    else:
        assert not data['runs'] and data['outcome'] == dict.fromkeys(MODES, 'unconfirmed')
    return data


def summarize(mode, families):
    outcomes = {pr: data['outcome'][mode] for pr, data in families.items()}
    counts = Counter(outcomes.values())
    a, b, c, d = [counts[k] for k in 'ABCD']
    scored = a + b + c + d
    runs = [r for data in families.values() for r in data['runs'] if r['mode'] == mode]
    times = [r['elapsed_s'] for r in runs]
    return dict(attempted=len(outcomes), outcome=outcomes, scorable=scored,
                A=a, B=b, C=c, D=d, retention=a/(a+b) if a+b else None,
                detection=(a+c)/scored if scored else None,
                commands=len(runs), verdicts=Counter(r['verdict'] for r in runs),
                elapsed_s=round(sum(times), 4), median_command_s=median(times) if times else None,
                peak_kib=max((r['peak_kib'] for r in runs), default=None))


def inputs(families):
    builds = {key: row for data in families.values() for key, row in data['builds'].items()}

    def check(key, ref, watch, changes):
        build = builds.pop(key)
        assert git('rev-parse', ref) == build['ref']
        assert sha256(source(ref, 'Cargo.lock').encode()).hexdigest() == build['lock']
        assert {p:sha256(t.encode()).hexdigest() for p,t in changes.items()} == build['files']

    historical(FIX, check)
    prepare(check)
    assert not builds
    settings = ['seed', 'timeout_s', 'jobs', 'profile_test_debug', 'cache', 'tools', 'platform', 'python']
    common = {k:families['682'][k] for k in settings}
    for data in families.values():
        assert all(data[k] == common[k] for k in settings)
        assert data['original'] == git('rev-parse', BASE)
    return dict(reviewed=git('rev-parse', HEAD), upstream=git('rev-parse', UPSTREAM),
                production_tree=git('rev-parse', BASE+'^{tree}'), settings=common,
                catalog_sha256=sha256(catalog().encode()).hexdigest(),
                lock_sha256=sha256(source(BASE, 'Cargo.lock').encode()).hexdigest())


def diagnostics(data):
    ids = data['inventory']['discovery-combined']
    assert ids == data['inventory']['discovery-baseline']
    counts = {side:Counter() for side in SIDES + ['trace']}
    trace = json.loads((OUT/'trace.json').read_text())
    assert sha(OUT/'trace-list.log') == trace['list_sha256']
    for step in [trace, trace['w682']]:
        assert sha(OUT/(step['key']+'.log')) == step['log_sha256']
    for name in ['diagnostic', 'traces']:
        rows = json.loads((OUT/f'{name}.json').read_text())
        assert len({row['key'] for row in rows}) == len(rows)
        for row in rows:
            path = OUT/(row['key']+'.log')
            assert sha(path) == row['log_sha256']
            text = path.read_text()
            side = 'trace'
            if name == 'diagnostic':
                side = row['binary'].split('-')[-1]
                verdict, actual = evaluate(text, row['exit'], ids)
                assert verdict == row['verdict'] and sorted(actual) == ids
            result = 'pass' if row['exit'] == 0 else 'other'
            if 'expected change under replacement .agents/skills' in text and 'changed_paths: ["AGENTS.md"]' in text:
                result = 'agents_only'
            elif 'timed out waiting for ready configuration watch' in text:
                result = 'ready_timeout'
            counts[side][result] += 1
    assert all(sum(c.values()) == 100 for c in counts.values())
    return counts


if __name__ == '__main__':
    families = {pr: verify(pr) for pr in FIX}
    summary = {m: summarize(m, families) for m in MODES}
    summary['inputs'] = inputs(families)
    summary['publication'] = 'c9dbe5b3d3868f5544aec4a62d8ab2c300f57522'
    summary['rebased_plan'] = git('rev-parse', '614a979c0')
    if (OUT/'diagnostic.json').exists():
        summary['unscored_682'] = diagnostics(families['682'])
    if (HERE/'logs.tar.gz').exists():
        summary['logs_sha256'] = sha(HERE/'logs.tar.gz')
    summary['evidence_sha256'] = {pr:sha(HERE/f'{pr}.json') for pr in FIX}
    save(HERE/'summary.json', summary)
    print(json.dumps(summary, indent=2))
