from collections import Counter
import csv
import gzip
import json
from pathlib import Path
from random import Random
from statistics import median
import subprocess
import sys

from measure import BASE, COMBINED, digest, save
from scope import REVIEWED

HERE = Path(__file__).resolve().parent
MODES = ('retention', 'discovery')
ARMS = ('baseline', 'combined')


def load(path):
    return json.loads((HERE / path).read_text())


def git(*args):
    return subprocess.check_output(['git', *args], cwd=HERE, text=True).strip()


def cohort():
    cases = list(csv.DictReader((HERE / 'cases.tsv').read_text().splitlines(), delimiter='\t'))
    history = dict(line.split('\t') for line in (HERE / 'history.tsv').read_text().splitlines())
    assert list(history) == git('rev-list', '--first-parent', BASE).splitlines()
    assert len(history) == 351 and list(history.values()).count('-') == 5
    assert len({c['pr'] for c in cases}) == 20
    for case in cases:
        assert history[case['merge']] == case['pr']
        assert git('rev-parse', case['merge']+'^') == case['first_parent']
    return [case['pr'] for case in cases if case['selection'] == 'priority']


def results(mode):
    families = {}
    for pr in ['158', '682', '690']:
        data = load('runtime/'+pr+'.json')
        failures = {arm: sorted({test for r in data['runs'] if r['mode'] == mode and r['arm'] == arm
                                and r['verdict'] == 'matching' for test in r['failed']}) for arm in ARMS}
        families[pr] = dict(score=data['outcome'][mode], checks=failures, fix=data['fix'])
    durable = load('durable/results.json')
    for pr, case in durable['modes'][mode]['cases'].items():
        failures = {a: sorted(set().union(*case[rev[:9]]['failures'])) for a, rev in zip(ARMS, (BASE, COMBINED))}
        families[pr] = dict(score=case['class'], checks=failures)
    for row in load('client/summary.json')['matrix']:
        if row['mode'] == mode and row['family'] != 'synthetic':
            families[row['family']] = dict(score=row['score'], checks={a: row['cells'][a]['failures'] for a in ARMS})
    return families


def paired(families):
    values = [row['score'] for row in families.values() if row['score'] in tuple('ABCD')]
    counts = Counter(values)
    a,b,c,d = (counts[k] for k in 'ABCD')
    n = len(values)
    result = dict(attempted=len(families), scorable=n, A=a, B=b, C=c, D=d,
                  retention=a/(a+b) if a+b else None, baseline=(a+b)/n if n else None,
                  combined=(a+c)/n if n else None, delta=(c-b)/n if n else None,
                  losses=[p for p,r in families.items() if r['score']=='B'])
    if n:
        rng = Random(757)
        draws = [rng.choices(values, k=n) for _ in range(10000)]
        changes = sorted((sample.count('C') - sample.count('B'))/n for sample in draws)
        result['pairedDelta95'] = [changes[249], changes[9749]]
    return result


def costs(mode, arm, families):
    observed = []
    detected = {pr for pr, case in families.items() if case['score'] in (('A','B') if arm == 'baseline' else ('A','C'))}
    for pr in ('690', '682', '158'):
        for r in load(f'runtime/{pr}.json')['runs']:
            if (r['mode'], r['arm']) == (mode, arm):
                observed.append((pr, r['rep'], r['elapsed_s'], r['peak_kib'], r['side']=='fault' and r['verdict']=='matching'))
    for lane in ('web','rust'):
        for r in load('client/'+lane+'.json')['runs']:
            if (r['mode'], r['arm']) == (mode, arm) and r['family'] != 'synthetic':
                matching = r['fault'] and r['family'] in detected and sorted(r['exceptions']) == families[r['family']]['checks'][arm]
                observed.append((r['family'], r['rep'], r['seconds'], r['peakKiB'], matching))
    revision = BASE if arm == 'baseline' else COMBINED
    with gzip.open(HERE/'durable/commands.jsonl.gz', 'rt') as commands:
        for row in map(json.loads, commands):
            if not row['name'].startswith(('s1-', 's2-')):
                continue
            rep, pr, selection, suite, state, unit = row['name'].split('-', 5)
            if (selection, suite) != (mode, revision[:9]) or unit == 'omit':
                continue
            matches = set(row['argv'][2:-1]) & set(families[pr]['checks'][arm])
            matching = bool(int(state) and row['rc'] == 101 and matches and unit not in ('native','all'))
            observed.append((pr, int(rep[1:]), row['ms']/1000, row['rss_kib'], matching))
    missing = sorted(set(families) - {r[0] for r in observed})
    times = [r[2] for r in observed]
    minutes = sum(times)/60
    failures = [r[2] for r in observed if r[4] and r[0] in detected]
    unique = {r[0] for r in observed if r[4] and r[0] in detected}
    assert unique == detected
    return dict(commands=len(times), missing=missing, runnerMinutes=round(minutes, 4), peakKiB=max(r[3] for r in observed),
                medianCommandSeconds=round(median(times), 4), p95CommandSeconds=sorted(times)[(95*len(times)-1)//100],
                shortestMatchingCommandSeconds=min(failures, default=None), distinct=len(unique),
                defectsPerRunnerMinute=round(len(unique)/minutes, 4),
                secondsByRep=[round(sum(t for _,rep,t,_,_ in observed if rep==n), 4) for n in (1,2)])


def aggregate():
    priority = cohort()
    report = dict(baseline=BASE, combined=COMBINED, reviewed=REVIEWED, manifest=digest(HERE/'cases.tsv'))
    for mode in MODES:
        families = results(mode)
        assert set(priority) == set(families) and len(families) == 8
        report[mode] = dict(families={pr: families[pr] for pr in priority}, summary=paired(families),
                            execution={arm: costs(mode, arm, families) for arm in ARMS})
    return report


if __name__ == '__main__':
    report = aggregate()
    path = HERE/'results/history.json'
    if sys.argv[1:] == ['--record']:
        save(path, report)
    assert load('results/history.json') == report
    for mode in MODES:
        print(mode, report[mode]['summary'])
