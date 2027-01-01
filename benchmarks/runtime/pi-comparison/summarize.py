"""Reduce each independent process to one observation before resampling."""
import argparse
from collections import defaultdict
import json
from pathlib import Path
import random
from statistics import median
import sys

from oracle import check_schedule, validate

BOOTSTRAPS = 10_000
SEED = 782


def metrics(row):
    validate(row)
    first, read, held, *warm = row['turn_ms']
    latency = sum(row['turn_ms'])
    turns = row['turns']
    per_request = row['provider_ms']
    services = per_request[-len(warm):]
    process = row['processes'].values()
    values = {
        'first_ms': first, 'read_ms': read, 'held_ms': held, 'gate_ms': row['wait_ms'],
        'warm_ms': median(warm), 'warm_admission_ms': median(row['admission_ms'][3:]),
        'warm_arrival_ms': median(row['to_provider_ms'][3:]),
        'warm_provider_ms': median(services),
        'warm_tail_ms': median(row['settlement_tail_ms'][3:]),
        'warm_excluding_service_ms': median(t - s for t, s in zip(warm, services, strict=True)),
        'warm_turns_per_s': 1000 * len(warm) / sum(warm),
        'all_turns_ms': latency, 'reopen_ms': row['reopen_ms'],
        'history_ms': row['history_ms'], 'fork_ms': row['fork_ms'],
        'requests': row['requests'], 'request_bytes': sum(row['request_bytes']),
        'last_request_bytes': row['request_bytes'][-1], 'sqlite_bytes': row['sqlite_bytes'],
        'process_cpu_ms': sum(p['cpu_ms'] for p in process),
        'peak_kib': max(p['peak_kib'] for p in process),
        'last_four_ms': median(warm[-4:]),
    }
    if row.get('format') == 2:
        values.update(tool_gap_ms=row['tool_gap_ms'], response_bytes=sum(row['response_bytes']),
                      loop_cpu_ms=row['loop_cpu_ms'], cpu_ms_per_turn=row['loop_cpu_ms'] / turns,
                      read_access_events=row['tool_reads'])
        if row['fault']:
            values['retry_gap_ms'] = row['retry_gap_ms']
        if 'rpc' in row:
            values.update({f'rpc_{k}': v for k, v in row['rpc'].items()})
            values['ping_ms'] = median(row['ping_ms'])
            output = row['observed_output_ms'][3:]
            values['missing_warm_output'] = output.count(None)
            if None not in output:
                values['warm_observed_output_ms'] = median(output)
    return values


def interval(ratios):
    rng = random.Random(SEED)
    samples = sorted(median(rng.choices(ratios, k=len(ratios))) for _ in range(BOOTSTRAPS))
    return [samples[249], samples[9749]]


def paired(lhs, rhs):
    if lhs.keys() != rhs.keys():
        raise ValueError('unmatched process runs')
    keys = set.intersection(*(set(r) for r in [*lhs.values(), *rhs.values()]))
    result = {}
    for key in sorted(keys):
        values = [(lhs[i][key], rhs[i][key]) for i in sorted(lhs)]
        if any(a == 0 for a, _ in values):
            result[key] = {'absolute_pairs': values}
            continue
        ratios = [b / a for a, b in values]
        result[key] = {'median_ratio': median(ratios)}
        if len(ratios) >= 10:
            result[key]['ci95'] = interval(ratios)
    return result


def summarize(rows, meta=None):
    groups = defaultdict(dict)
    if not rows or any(r['errors'] for r in rows):
        raise ValueError('empty or failed campaign; inspect samples before comparing')
    if len({(r.get('format'), r.get('fault', False)) for r in rows}) != 1:
        raise ValueError('mixed workloads or driver versions')
    for row in rows:
        group = groups[row['turns'], row['side']]
        if row['run'] in group:
            raise ValueError('duplicate process run')
        group[row['run']] = metrics(row)
    sides = sorted(set(k[1] for k in groups))
    sizes = sorted(set(k[0] for k in groups))
    runs = max(r['run'] for r in rows) + 1
    if meta:
        check_schedule(rows, meta)
    report = {'runs': runs, 'fault': rows[0].get('fault', False), 'bootstrap_seed': SEED,
              'resamples': BOOTSTRAPS if runs >= 10 else 0, 'levels': {}, 'paired': {}, 'growth': {}}
    for size in sizes:
        levels = report['levels'][size] = {}
        for side in sides:
            group = groups[size, side]
            if group.keys() != set(range(runs)):
                raise ValueError(f'missing run for {side} at {size}')
            levels[side] = {}
            for key in sorted(set.intersection(*(set(row) for row in group.values()))):
                values = [r[key] for r in group.values()]
                levels[side][key] = dict(median=median(values), min=min(values), max=max(values))
        if {'baseline', 'candidate'} <= set(sides):
            report['paired'][size] = paired(groups[size, 'baseline'], groups[size, 'candidate'])
    for size in sizes[1:]:
        report['growth'][f'{size}/{sizes[0]}'] = {
            side: paired(groups[sizes[0], side], groups[size, side]) for side in sides}
    return report


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', nargs='?', type=Path)
    args = parser.parse_args()
    meta = None
    if args.directory:
        meta = json.loads((args.directory / 'metadata.json').read_text())
        lines = (args.directory / 'samples.jsonl').read_text().splitlines()
    else:
        lines = sys.stdin
    if not __debug__:
        raise SystemExit('enable Python assertions')
    print(json.dumps(summarize([json.loads(line) for line in lines], meta), indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
