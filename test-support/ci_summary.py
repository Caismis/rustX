"""Summarize recorded FULL attempts. Pair successful dispatches by block and cache condition."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
from statistics import median

from ci_timing import seconds


def summarize(run):
    jobs = {job['id']: job for job in run['jobs']}
    active = [job for job in jobs.values() if not job['reused'] and job['conclusion'] != 'skipped']
    path = [jobs[i] for i in run['critical_path_ids']]
    if path:
        for current, following in zip(path, path[1:]):
            if current['id'] != following['last_dependency_id']:
                raise ValueError('broken dependency chain')
        if path[-1]['key'] != 'verification' or run['wall_s'] != seconds(run['created_at'], path[-1]['completed_at']):
            raise ValueError('wrong verdict clock')
    if run['conclusion'] == 'success' and (not path or run['missing_jobs'] or path[-1]['conclusion'] != 'success'):
        raise ValueError('incomplete successful run')
    compute = sum(job['duration_s'] or 0 for job in active) / 60
    if abs(compute - run['runner_minutes']) > 1e-6:
        raise ValueError('wrong runner total')
    steps = [s for job in active for s in job['steps'] if s['conclusion'] != 'skipped']

    def overhead(pattern):
        return sum(s['duration_s'] or 0 for s in steps if re.search(pattern, s['name'], re.I))

    return {
        'run': run['id'], 'attempt': run['run_attempt'], 'url': run['attempt_url'],
        'arm': run['arm'], 'pair': run['pair'], 'cache': run['cache'], 'outcome': run['conclusion'],
        'revision': run['head_sha'], 'source': run['source'], 'wall_s': run['wall_s'],
        'runner_min': round(compute, 3), 'queue_s': sum(j['queue_s'] or 0 for j in active),
        'path': [job['name'] for job in path],
        'spare_s': {j['key']: j['spare_s'] for j in active if j['key'] in (
            'rust-contracts', 'rust-contracts-post', 'rust-member-build', 'rust-docs',
            'rust-boundaries', 'native-schedules',
            'production-proofs', 'native-conformance', 'formal-verification')},
        'build_s': {j['key']: j['duration_s'] for j in active if j['key'] in (
            'rust-contracts', 'rust-contracts-post', 'rust-member-build', 'rust-docs', 'rust-boundaries')},
        'slowest_shard_s': {lane: max((j['duration_s'] for j in active if j['key'] == f'{lane}-shard'), default=None)
                            for lane in ('rust-contracts', 'rust-boundaries', 'browser')},
        'upload_s': overhead('upload-artifact'), 'download_s': overhead('download-artifact'),
        'pack_s': overhead('^Pack(age)? (the|only|workspace)|^Prepare default helpers'),
        'restore_s': overhead('^Restore the (packed|trace|member)'),
        'cache_s': overhead('cache (rust|loom|the verified verus)|rust-cache@|actions/cache/'),
        'failures': [j['name'] for j in active if j['conclusion'] != 'success'],
    }


def verify_checks(runs, checks):
    for digest, items in checks.items():
        if hashlib.sha256(json.dumps(items, separators=(',', ':')).encode()).hexdigest() != digest:
            raise ValueError(f'corrupt inventory {digest}')
    for run in runs:
        if run['arm'] == 'A' or run['conclusion'] != 'success' or run['run_attempt'] != 1:
            continue
        for name, (count, digest) in run['checks'].items():
            if not count or len(checks[digest]) != count:
                raise ValueError(f'incomplete {name} in {run["id"]}')
        if not run['checks']:
            raise ValueError('empty inventory')


def compare(runs):
    rows = []
    for run in runs:
        row = summarize(run)
        if 'checks' in run:
            row['checks'] = run['checks']
        rows.append(row)
    cells = {}
    for row in rows:
        if row['attempt'] != 1 or row['outcome'] != 'success':
            continue
        triple = cells.setdefault((row['cache'], row['pair']), {})
        if row['arm'] in triple:
            raise ValueError('duplicate successful cell')
        triple[row['arm']] = row
    matched = {}
    for cache in ('cold', 'warm'):
        matched[cache] = {}
        for arm in 'AB':
            pairs = {i: t for (state, i), t in cells.items() if state == cache and arm in t and 'C' in t}
            result = {'pairs': sorted(pairs)}
            matched[cache][f'C-{arm}'] = result
            if not pairs:
                continue
            if arm == 'B':
                for i, t in pairs.items():
                    if t['B'].get('checks') != t['C'].get('checks'):
                        raise ValueError(f'different B and C inventories in pair {i} {cache}')
            for metric in ('wall_s', 'runner_min'):
                changes = {i: round(t['C'][metric] - t[arm][metric], 3) for i, t in pairs.items()}
                result[metric] = {
                    'median': {a: round(median(t[a][metric] for t in pairs.values()), 3) for a in (arm, 'C')},
                    'paired_changes': changes,
                    'median_change': round(median(changes.values()), 3),
                }
    return {'attempts': rows, 'matched': matched}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('evidence', type=Path)
    args = parser.parse_args()
    with gzip.open(args.evidence, 'rt') as stream:
        runs = json.load(stream)
    with gzip.open(args.evidence.with_name('checks.json.gz'), 'rt') as stream:
        verify_checks(runs, json.load(stream))
    print(json.dumps(compare(runs), indent=2))
