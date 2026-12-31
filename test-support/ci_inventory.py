"""Compare successful first-attempt FULL A and C dispatches using gh.

Run from the optimized checkout. JSON includes both inventories and their
differences. Invalid or unmatched evidence exits with status 2.
"""

import argparse
from collections import Counter
from io import BytesIO
import json
from pathlib import Path
import re
import subprocess
from zipfile import BadZipFile, ZipFile

from formal_checks import DURABLE_MODELS, REQUEST_MODELS
from verify_loom import MODELS as LOOM_MODELS
from verification_inventory import specs
from verify_lifecycles import CASES, PACKAGES

MEMBERS = 'Deterministic contracts (doctests + members)'
BOUNDARY = 'Boundary suites (Linux)'
LOOM = 'Loom production schedules'
FLEET = {
    **dict.fromkeys(('lanes', 'none', 'live'), 'Model checking completed. No error has been found.'),
    **dict.fromkeys(('stale', 'post', 'key', 'fence', 'run', 'member', 'partial'),
                    'Error: Invariant Safety is violated.'),
    'fifo': 'Error: Invariant FIFO is violated.',
    'independent': 'Error: Invariant Blocked is violated.',
    'later': 'Error: Invariant NoLater is violated.',
    'unfair': 'Error: Temporal property Progress was violated.',
}


def rust(load, sha, lane):
    inventory = load(f'rust-{lane}-inventory', f'{lane}-inventory/inventory.json')
    if inventory['manifest']['git_head'] != sha:
        raise ValueError(f'wrong {lane} revision')
    ran = Counter()
    for index, assigned in enumerate(inventory['shards']):
        report = load(f'rust-{lane}-shard-{index}', 'report.json')
        results = report['results']
        if (report['shard'] != index or Counter(results.keys()) != Counter(assigned)
                or set(results.values()) != {'ok'}):
            raise ValueError(f'unexpected {lane} shard {index} results')
        ran.update(results.keys())
    expected = Counter(f'{path}::{name}' for path, harness in inventory['harnesses'].items()
                       for name in harness['runnable'])
    if ran != expected or ran != Counter(inventory['runnable']) or set(ran.values()) != {1}:
        raise ValueError(f'incomplete or duplicate {lane} execution')
    names = []
    for key in ran:
        path, name = key.split('::', 1)
        owner = re.sub('-[a-f0-9]{16}$', '', Path(path).name)
        names.append(f'{owner}::{name}')
    if len(names) != len(set(names)):
        raise ValueError(f'ambiguous {lane} identities')
    return names


def browser(load, sha):
    inventory = load('browser-inventory', 'browser-inventory.json')
    report = load('web-console-browser-report', 'report.json')
    expected = {case['id']: case['file'] for case in inventory['tests']}
    if (inventory['commit'] != sha or inventory['selection'] != 'full' or not expected
            or len(expected) != len(inventory['tests']) or len(expected) != inventory['discovered']):
        raise ValueError('invalid FULL browser inventory')
    results = {'passed': [], 'skipped': []}
    for spec in specs(report):
        for test in spec['tests']:
            key = f"{spec['id']}@{test['projectName']}"
            statuses = [result['status'] for result in test['results']]
            if expected.pop(key, None) != spec['file'] or statuses not in (['passed'], ['skipped']):
                raise ValueError(f'unexpected browser result {key}: {statuses}')
            results[statuses[0]].append(f"{spec['file']}::{key}")
    if expected or not results['passed']:
        raise ValueError('missing browser results')
    return {'browser': results['passed'], 'browser_skipped': results['skipped']}


def libtest(text):
    names = re.findall(r'^test (.+) \.\.\. ok$', text, re.M)
    counts = re.findall(r'^test result: ok\. (\d+) passed; 0 failed;', text, re.M)
    if not names or len(names) != sum(map(int, counts)):
        raise ValueError('incomplete libtest results')
    return names


def logs(read, arm, sha):
    if f'FULL verification holds for commit `{sha}`' not in read('Experimental verdict').splitlines():
        raise ValueError('missing FULL verdict for tested commit')
    if arm == 'a':
        members = read(MEMBERS) + '\n' + read(BOUNDARY)
    else:
        members = read('Workspace member tests') + '\n' + read('Workspace doctests')
    formal = read('TLA+ and Lean')
    models = [*REQUEST_MODELS, *DURABLE_MODELS, *CASES]
    observed = [line for line in formal.splitlines() if line in models]
    expected = models if arm == 'c' else [name for name in models if name not in PACKAGES]
    if Counter(observed) != Counter(expected):
        raise ValueError('incomplete lifecycle model log')
    root_count = sum(len(cases) for model, (_, cases) in CASES.items() if model not in PACKAGES)
    if f'Verified {root_count} Rust witnesses' not in read('Boundary suites coverage').splitlines():
        raise ValueError('missing root lifecycle witness verification')
    provider = re.findall(r'^(\d+) passed in ', members, re.M)
    if not provider:
        raise ValueError('missing provider results')
    checks = {'members': libtest(members), 'models': observed, 'provider_passed': provider,
              'loom': [], 'fleet': []}
    if arm == 'c':
        count = sum(len(CASES[model][1]) for model in PACKAGES)
        if f'Verified {count} Rust witnesses' not in members.splitlines():
            raise ValueError('missing member lifecycle witness verification')
        checks['fleet'] = [line for line in formal.splitlines() if line.partition(': ')[0] in FLEET]
        if Counter(checks['fleet']) != Counter(f'{name}: {result}' for name, result in FLEET.items()):
            raise ValueError('missing, duplicated or unexpected Fleet result')
        checks['loom'] = libtest(read(LOOM))
        if Counter(checks['loom']) != Counter(LOOM_MODELS):
            raise ValueError('missing or unexpected Loom witnesses')
    return checks


def witnesses(checks):
    root = checks['contracts'] + checks['boundaries']
    found = []
    for model, (_, cases) in CASES.items():
        if model not in checks['models']:
            continue
        passed = checks['members'] if model in PACKAGES else root
        for case in cases:
            matches = [name for name in passed if name.endswith('::' + case)]
            if len(matches) != 1:
                raise ValueError(f'{model} witness {case} matched {matches}')
            found.append(f'{model}::{matches[0]}')
    return found


def collect(api, run_id, arm):
    path = f'runs/{run_id}'
    run = json.loads(api(path))
    if (run['id'] != run_id or run['run_attempt'] != 1 or run['status'] != 'completed'
            or run['conclusion'] != 'success' or run['event'] != 'workflow_dispatch'
            or not re.fullmatch(r'FULL comparison [a-z0-9]+-[1-9]\d*-' + arm, run['name'])):
        raise ValueError(f'{run_id} must be a successful first-attempt {arm.upper()} dispatch')
    sha = run['head_sha']
    jobs = json.loads(api(path + '/attempts/1/jobs?per_page=100'))
    artifacts = json.loads(api(path + '/artifacts?per_page=100'))
    successful = [j for j in jobs['jobs'] if j['conclusion'] == 'success']
    job_ids = {j['name']: j['id'] for j in successful}
    if len(job_ids) != len(successful):
        raise ValueError('ambiguous successful jobs')
    files = {a['name']: a['id'] for a in artifacts['artifacts']}
    if len(jobs['jobs']) != jobs['total_count'] or len(files) != artifacts['total_count']:
        raise ValueError('incomplete jobs or ambiguous artifacts')

    def read(name):
        text = api(f'jobs/{job_ids[name]}/logs').decode('utf-8-sig')
        return re.sub(r'^\d{4}-\S+Z ', '', text.replace('\r', ''), flags=re.M)

    def load(name, filename):
        with ZipFile(BytesIO(api(f'artifacts/{files[name]}/zip'))) as archive:
            return json.loads(archive.read(filename))

    checks = logs(read, arm, sha)
    replaced = ({'Deterministic contracts (Linux)', BOUNDARY, MEMBERS} if arm == 'a'
                else {'Contracts and boundary builds (Linux)', LOOM, 'Workspace member tests',
                      'Workspace member builds (Linux)', 'Workspace doctests'})
    if not replaced <= job_ids.keys():
        raise ValueError(f'missing successful jobs: {sorted(replaced - job_ids.keys())}')
    checks['common_jobs'] = job_ids.keys() - replaced
    for lane in ('contracts', 'boundaries'):
        checks[lane] = rust(load, sha, lane)
    checks.update(browser(load, sha))
    checks['witnesses'] = witnesses(checks)
    return {'run': run_id, 'sha': sha, 'workflow': run['name'],
            'checks': {key: sorted(values) for key, values in checks.items()}}


def compare(a, c):
    if a['workflow'][:-1] != c['workflow'][:-1]:
        raise ValueError('different experiment pairs')
    changes = {}
    for suite, before in a['checks'].items():
        left, right = Counter(before), Counter(c['checks'][suite])
        if left != right:
            changes[suite] = {'lost': left - right, 'added': right - left}
    return changes


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('A', type=int)
    parser.add_argument('C', type=int)
    parser.add_argument('--repo', default='{owner}/{repo}')
    args = parser.parse_args()

    def api(path):
        return subprocess.check_output(['gh', 'api', '--allow-escape-sequences',
                                        f'repos/{args.repo}/actions/{path}'])

    try:
        a = collect(api, args.A, 'a')
        c = collect(api, args.C, 'c')
        changes = compare(a, c)
    except (BadZipFile, KeyError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
    print(json.dumps({'A': a, 'C': c, 'differences': changes}, indent=2))
