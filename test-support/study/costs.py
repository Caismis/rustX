"""Audit matched Linux command inventories and account for shared work once per arm."""
import argparse
from collections import Counter
import json
from pathlib import Path
import runpy
from statistics import median
import subprocess
import tempfile

from blocks import FEED, PROPERTY, TRACES, checks
from measure import BASE, COMBINED, CURRENT, digest, save

RESULTS = Path(__file__).parent / 'results'
CHANGE = {'path': 'web-console/src/presentation/agent/toolCss.ts', 'status': 'modified'}
EXTRA = {'loom', 'proof', 'pairs', 'trace', 'fleet', 'witness'}
FULL = {'types', 'stage', 'native', 'earlier'}
OMIT = {'Proptest': {'types'}, 'fast-check': {'web'}, 'Loom': {'loom'},
        'Verus': {'proof'}, 'protocol': {'pairs', 'trace'}}
# FULL no longer runs Verus at the current revision, and its rerun omits the capture lane.
DROPPED = {COMBINED: set(), CURRENT: {'proof', 'capture'}}


def planner(revision):
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / 'verification.py'
        source.write_bytes(subprocess.check_output(['git', 'show', f'{revision}:.github/scripts/verification.py']))
        policy = runpy.run_path(str(source))
        profiles = {p: policy['plan'](event, [CHANGE]) for p, event in [('fast', 'pull_request'), ('full', 'push')]}
        assert all(plan['profile'] == profile for profile, plan in profiles.items())
        return {'policy': digest(source), 'plans': profiles}


def collect(folder):
    rows = []
    for path in sorted(folder.glob('*/*.json')):
        if path.parent.name not in ('web', 'rust', 'models', 'trace', 'capture', 'loom', 'proof'):
            continue
        row = json.loads(path.read_text())
        assert row['id'] == path.stem and row['logSha256'] == digest(path.with_suffix('.log'))
        assert row['exit'] == 0 and row['checks'] and row['peakKiB'] > 0
        if row['group'] in ('earlier', 'pairs'):
            row['checks'] = checks(row['group'], path.with_suffix('.log').read_text(), None)
        rows.append(row)
    return rows


def inventory(rows, revision=COMBINED):
    found = {}
    for row in rows:
        group = row['group']
        key = (row['revision'], group)
        names = Counter(row['checks'])
        assert found.setdefault(key, names) == names, key
    cached = Counter(row['cacheDirectory'] for row in rows if row['group'].startswith('web'))
    assert len(cached) == 12 and set(cached.values()) == {2}
    for directory in cached:
        assert {row['cache'] for row in rows if row.get('cacheDirectory') == directory} == {'cold', 'warm'}
    for group, token in [('types', PROPERTY), ('web', FEED)]:
        all_ids = found[revision, group]
        fixed = found[revision, group + '-fixed']
        removed = list((all_ids - fixed).elements())
        assert fixed < all_ids and len(removed) == 1 and token in removed[0]
    for suite in (BASE, revision):
        models = subprocess.check_output(['git', 'ls-tree', '-r', '--name-only', suite, '.agents/skills'], text=True)
        retained = {Path(p).stem for p in models.splitlines() if '/model/' in p and p.endswith('.tla')}
        new = {'GoalLifecycle', 'ExecutionTransport'}
        if suite != BASE:
            assert new <= found[suite, 'pairs'].keys()
            retained -= new
        assert len(retained) == 25 and retained <= found[suite, 'earlier'].keys()
        assert not (new & found[suite, 'earlier'].keys())
    assert len(found[revision, 'loom']) == 3 and len(found[revision, 'witness']) == 3
    assert len(found[revision, 'trace']) == TRACES[revision]
    if 'capture' not in DROPPED[revision]:
        for group in ('trace', 'witness'):
            captured = 'capture' if group == 'trace' else 'capture-witness'
            assert found[revision, group] == found[revision, captured]


def compare(rows, revision=COMBINED):
    inventory(rows, revision)
    pairs = []
    for profile in ('fast', 'full'):
        base = {'web'} | (FULL if profile == 'full' else set())
        combined = base | (EXTRA - DROPPED[revision] if profile == 'full' else set())
        arms = {'baseline': base, 'combined': combined}
        for tool, omitted in OMIT.items():
            if omitted <= combined and not (tool == 'protocol' and 'capture' in DROPPED[revision]):
                if tool == 'protocol':
                    arms[tool] = (combined - omitted - {'witness'}) | {'capture', 'capture-witness'}
                else:
                    arms[tool] = combined - omitted | {g + '-fixed' for g in omitted if g in ('web', 'types')}
        for cache in ('cold', 'warm'):
            for rep in (1, 2):
                for arm, groups in arms.items():
                    suite = BASE if arm == 'baseline' else revision
                    selected = [r for r in rows if r['revision'] == suite and r['profile'] == profile
                                and r['cache'] == cache and r['repetition'] == rep and r['group'] in groups]
                    assert Counter(r['group'] for r in selected) == Counter(groups), (profile, cache, rep, arm)
                    seconds = sum(r['seconds'] for r in selected)
                    setup = sum(r['seconds'] for r in selected if r['group'] == 'stage')
                    pairs.append(dict(profile=profile, cache=cache, repetition=rep, arm=arm,
                                      ids=[r['id'] for r in selected], serialSeconds=round(seconds, 3),
                                      stagingSeconds=setup, minutes=round(seconds/60, 5),
                                      maxCommandKiB=max(r['peakKiB'] for r in selected)))
    assert {i for p in pairs for i in p['ids']} == {r['id'] for r in rows}
    return pairs


def render(pairs):
    print('| Profile | Cache | Arm | Seconds (both repetitions) | Median minutes | Median staging s | Max KiB |')
    print('| --- | --- | --- | ---: | ---: | ---: | ---: |')
    for key in dict.fromkeys((p['profile'], p['cache'], p['arm']) for p in pairs):
        chosen = [p for p in pairs if (p['profile'], p['cache'], p['arm']) == key]
        values = [p['serialSeconds'] for p in chosen]
        label = key[2] if key[2] in ('baseline', 'combined') else 'Without ' + key[2]
        print(f'| {key[0].upper()} | {key[1]} | {label} | {values[0]}, {values[1]} | '
              f'{median(values)/60:.2f} | {median(p["stagingSeconds"] for p in chosen):.2f} | '
              f'{max(p["maxCommandKiB"] for p in chosen):,} |')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--collect', type=Path)
    parser.add_argument('--revision', choices=[COMBINED, CURRENT], default=COMBINED,
                        help='suite revision of the combined arm')
    args = parser.parse_args()
    path = RESULTS / ('costs.json' if args.revision == COMBINED else f'costs-{args.revision[:9]}.json')
    if args.revision == CURRENT:
        run = planner(CURRENT)['plans']['full']['run']
        assert run['native-schedules'] and 'production-proofs' not in run
    if args.collect:
        rows = collect(args.collect)
        data = {'change': CHANGE, 'policies': {r: planner(r) for r in (BASE, args.revision)},
                'commands': rows, 'arms': compare(rows, args.revision)}
        save(path, data)
    data = json.loads(path.read_text())
    assert data['policies'] == {r: planner(r) for r in (BASE, args.revision)}
    assert data['arms'] == compare(data['commands'], args.revision)
    render(data['arms'])
