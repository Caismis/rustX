import json
import runpy
import subprocess
from datetime import datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace

BASELINE = 'c23cfb6153eb39eb8e20c12f56977f9170661dad'
HEAD = '358c2f6d193f5285b2547b2d348f966290ecdda1'
BASE = '9d0dfce5caa8327a7761af1cc2987cf2cf9a4cc4'
MERGE = '0a1a613baf86b7d0fbb985c85756954b9209d114'


def baseline_policy():
    source = subprocess.check_output(
        ['git', 'show', f'{BASELINE}:.github/scripts/verification.py'],
        cwd=Path(__file__).resolve().parents[1],
    )
    with TemporaryDirectory() as directory:
        path = Path(directory) / 'verification.py'
        path.write_bytes(source)
        return SimpleNamespace(**runpy.run_path(str(path)))


def github(path):
    return subprocess.check_output(
        ['gh', 'api', '--allow-escape-sequences', 'repos/Caismis/rustX/' + path], text=True
    )


def costs(run, jobs):
    time = datetime.fromisoformat
    wall = time(run['updated_at']) - time(run['created_at'])
    seconds = sum((time(job['completed_at']) - time(job['started_at'])).total_seconds()
                  for job in jobs if job['conclusion'] != 'skipped')
    return wall.total_seconds(), round(seconds / 60, 2)


def replay(verification, event, changes, log, head=None, tested=None):
    historical = json.loads(log.split('  PLAN: ', 1)[1].splitlines()[0])
    needs, _ = json.JSONDecoder().raw_decode(log.split('  NEEDS: ', 1)[1])
    results = {job: need['result'] for job, need in needs.items()}
    planned = verification.plan(event, changes)
    for key in ('profile', 'risk', 'surfaces', 'browser'):
        if planned[key] != historical[key]:
            raise ValueError(f'{key} differs from recorded plan')
    retired = {HEAD: {'rust-fast'}}
    for job in retired.get(head, set()):
        if results.get(job) != 'skipped':
            raise ValueError(f'unexpected historical result for {job}')
        del results[job]
    selected = [job for job, enabled in planned['run'].items() if enabled]
    if set(selected) != {job for job, enabled in historical['run'].items() if enabled}:
        raise ValueError('job selection differs from recorded plan')
    if results.get('plan') != 'success':
        raise ValueError('verification plan did not succeed')
    errors = verification.gate(planned, results, head, head, tested)
    report = {
        'profile': planned['profile'], 'browser': planned['browser'],
        'selected': [*verification.ALWAYS, *selected],
        'excluded': [k for k, v in planned['run'].items() if not v],
        'errors': errors,
    }
    if head:
        report['stale'] = verification.gate(planned, results, head, BASELINE, tested)
        del results['browser-report']
        report['missing'] = verification.gate(planned, results, head, head, tested)
        if not report['stale'] or not report['missing']:
            raise ValueError('gate accepted stale or missing evidence')
    return report


def sample(verification, run_id, event):
    path = f'actions/runs/{run_id}/attempts/1'
    run = json.loads(github(path))
    page = json.loads(github(path + '/jobs?per_page=100'))
    jobs = page['jobs']
    if len(jobs) != page['total_count'] or run['event'] != event or run['status'] != 'completed':
        raise ValueError('incomplete or unexpected attempt')
    gate, = [j for j in jobs if j['name'] == 'Merge verification']
    log = github(f"actions/jobs/{gate['id']}/logs")
    changes, head, tested = [], None, None
    if event == 'pull_request':
        head = HEAD
        if f'PR head `{HEAD}`, base `{BASE}`, tested merge `{MERGE}`' not in log:
            raise ValueError('unexpected tested comparison')
        parents = json.loads(github(f'commits/{MERGE}'))['parents']
        tested = {'base': BASE, 'merge': MERGE, 'parents': [p['sha'] for p in parents]}
        files = json.loads(github(f'compare/{BASE}...{HEAD}'))['files']
        changes = [{'path': f['filename'], 'status': f['status']} for f in files]
    if run['head_sha'] != (head or BASELINE):
        raise ValueError('unexpected run revision')
    report = replay(verification, event, changes, log, head, tested)
    verdict = 'failure' if report['errors'] else 'success'
    if verdict != gate['conclusion']:
        raise ValueError(f"{run_id}: replay disagrees with Merge verification")
    wall, minutes = costs(run, jobs)
    if event == 'schedule':
        formal, = [j for j in jobs if j['name'] == 'TLA+ and Lean' and j['conclusion'] == 'failure']
        lines = github(f"actions/jobs/{formal['id']}/logs").splitlines()
        failure = next(line for line in lines if 'tla2tools.jar: FAILED' in line)
        elapsed = datetime.fromisoformat(failure.split()[0]) - datetime.fromisoformat(run['created_at'])
        report['checksum_failure_seconds'] = round(elapsed.total_seconds(), 3)
    return dict(run=run_id, revision=run['head_sha'], event=event, verdict=verdict,
                wall_seconds=wall, runner_minutes=minutes, **report)


if __name__ == '__main__':
    policy = baseline_policy()
    for run_id, event in [(47062219635, 'pull_request'), (51716324941, 'push'), (52183983960, 'schedule')]:
        print(json.dumps(sample(policy, run_id, event), indent=2))
