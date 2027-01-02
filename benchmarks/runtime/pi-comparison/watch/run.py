"""Run isolated subscription samples from the checkout root. Compare within each endpoint."""
import argparse
from collections import defaultdict
from hashlib import file_digest
import json
from math import ceil
import os
from pathlib import Path
import random
import re
from statistics import median
import subprocess
import sys
import tempfile

BASE = Path('benchmarks/runtime/pi-comparison').resolve()
BROWSING = ('rustx-browse', 'rustx-restart')
WEB = ('rustx-client', *BROWSING)
ENDPOINTS = ('rustx-server', *WEB, 'durable-harness', 'roam-harness', 'roam-server', 'roam-client', 'roam-page')


def matrix(pattern):
    for endpoint in ENDPOINTS:
        for mode in ('text', 'probe', 'read', 'history'):
            if endpoint == 'rustx-server' and mode == 'read' or endpoint in WEB and mode == 'probe':
                continue
            counts = (1, 4) if mode == 'history' or endpoint in BROWSING else (0, 1, 4)
            selected = [n for n in counts if pattern.search(f'{endpoint}/{mode}/{n}')]
            if selected and 0 in counts and 0 not in selected:
                selected.append(0)
            for n in selected:
                yield endpoint, mode, n


def sample(args, endpoint, mode, count):
    side, tier = endpoint.split('-')
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(PATH=os.environ['PATH'], HOME=tmp, TMPDIR=tmp, OBS_MODE=mode,
                   OBS_COUNT=str(count), OBS_TIER=tier)
        if side != "rustx":
            env["OBS_WINDOW"] = str(args.pi_window)
            if args.timing:
                env["OBS_TIMING"] = "1"
        cwd = tmp
        if endpoint == 'rustx-server':
            cmd = [args.rustx_server, 'driver_sql_work', '--ignored', '--test-threads=1', '--nocapture']
        elif endpoint in WEB:
            cwd = Path.cwd()  # launcher imports checkout fixtures and creates its own work dir
            if args.meter_client:
                env.update(OBS_SQL='1', OBS_SQL_EVIDENCE=str(args.out / 'statements.jsonl'))
            cmd = [sys.executable, '-B', args.watch_dir / 'client/bench.py', args.rustx_client]
        else:
            work = Path(tmp) / 'work'
            work.mkdir()
            (work / 'note.txt').write_text('fixture-read.')
            cmd = ['node', '--conditions=source', BASE / 'watch/pi.mjs', args.pi, side, mode]
        try:
            output = subprocess.check_output(cmd, cwd=cwd, env=env, text=True, timeout=150)
        except subprocess.CalledProcessError as error:
            print(error.output, file=sys.stderr)
            raise
    rows = [json.loads(line[6:]) for line in output.splitlines() if line.startswith('PHASE ')]
    if endpoint in BROWSING:
        expected = ['first']
    elif mode == 'history':
        expected = ['first', 'history']
        if endpoint == 'rustx-server' or (side != 'rustx' and args.pi_window == 8):
            expected.append('history-rest')
    elif count:
        expected = ['first', 'live', 'detach', 'gap', 'reconnect']
    else:
        expected = ['live', 'gap']
    if count > 1:
        expected.insert(1, 'more')
    if count:
        expected.append('reopen')
    assert [r['phase'] for r in rows] == expected, output
    window = 8 if side == 'rustx' else args.pi_window
    if endpoint in BROWSING:
        size = {'text': 8, 'read': 12, 'history': 64}[mode]
        for row in rows:
            n = count if row['phase'] == 'more' else 1
            assert row['sizes'] == [size] * n
            assert row['tier'] == tier and row['visible_entries'] == size
            assert not set(row['requests']).intersection({'thread/resume', 'session/subscribe', 'session/checkpoint'})
            assert sum(p['returned'] for p in row['pages']) == size * (n - 1 if n > 1 else n)
    elif mode == 'history':
        assert rows[0]['entries'] == rows[-1]['entries'] == window
        total = window + sum(r['earlier'] for r in rows)
        assert total == (64 if side == 'rustx' else 65)
        rows[-2]['history_total'] = total
        pages = [r for r in rows[:-1] if r['phase'] != 'more']
        if endpoint == 'rustx-client':
            assert rows[-2]['pages'] == [
                {'at': 'older', 'limit': 32, 'returned': n} for n in (32, 24)
            ], rows[-2]
        if endpoint == 'rustx-server':
            assert [r['entries'] for r in pages] == [8, 32, 24]
        if side != 'rustx':
            assert [r['visible_entries'] for r in pages] == ([8, 32, 24] if window == 8 else [50, 14])
            assert sum(r['system_entries'] for r in pages) == 1
            assert all(r['visible_bytes'] > 0 for r in rows)
    elif count:
        assert rows[-1]['entries'] == (window if window == 8 else rows[-2]['entries'])
    for row in rows:
        phase = row['phase']
        if phase in ('first', 'history', 'history-rest', 'reopen'):
            assert row['entries_bytes'] > 0
        if phase.startswith('history'):
            assert row['earlier'] > 0 and row['earlier_bytes'] > 0
        if endpoint != 'rustx-server':
            assert (row['mode'], row['count']) == (mode, count)
        if side != 'rustx':
            assert ('select' in row) == ('other_db' in row) == (not args.timing)
            assert row['window_min'] == window
            assert (row['side'], row['tier']) == (side, tier)
            assert row['calls'] == {'live': 1 + (mode != 'text'), 'gap': 1}.get(phase, 0)
        if endpoint in WEB:
            expected_connections = {'first': 1, 'reconnect': 1, 'reopen': 1, 'detach': 0, 'gap': 0}.get(phase, count)
            assert len(row['sizes']) == expected_connections
            if phase == 'gap':
                assert row['notifications'] == 0 and row['views'] == 0
            if endpoint == 'rustx-client' and phase in ('first', 'more', 'reconnect', 'reopen'):
                # No input or provider work occurs during the detached-client handoff.
                assert row['checkpoint_bytes'] > 0
                assert row['views'] == row['trailing']['views'] == 0, (phase, row['inbound'], row['trailing']['inbound'])
                assert row.get('deltas', 0) == row['trailing'].get('deltas', 0) == 0, (phase, row['inbound'], row['trailing']['inbound'])
            if endpoint == 'rustx-client' and phase in ('reconnect', 'reopen'):
                assert row['requests'].count('session/subscribe') == 1, row['requests']
            assert sum(row['sizes']) == row['entries']
            if args.meter_client:
                assert 'sql' in row and 'databases' in row
                assert row['sql']['conversation']['commit'] > 0 or phase not in ('live', 'gap')
        if phase in ('gap', 'detach'):
            assert row['entries'] == 0 and row['visible_entries'] == 0
        if phase in ('first', 'history', 'history-rest', 'reopen'):
            assert row['encode_ns'] > 0 and row['visible_bytes'] > 0
        if phase == 'live':
            assert bool(row['entries']) == bool(count)
            assert row['notifications'] >= count
        row.update(endpoint=endpoint, mode=mode, count=count)
    return rows


def metrics(row):
    for k, v in row.items():
        if type(v) is int and k not in ('round', 'count'):
            yield k, v
        elif isinstance(v, dict) and k != "inbound":
            for key, value in metrics(v):
                yield f'{k}.{key}', value


def summarize(rows):
    samples = defaultdict(list)
    databases = {db['name'] for row in rows for db in row.get('databases', [])}
    for row in rows:
        if 'databases' in row:
            template = row['sql']['conversation']
            values = {entry['name']: entry for entry in row['databases']}
            row['by_db'] = {name: {k: values.get(name, {}).get(k, 0) for k in template}
                            for name in sorted(databases)}
    controls = {(r['round'], r['endpoint'], r['mode'], r['phase']): dict(metrics(r))
                for r in rows if not r['count']}
    pages = defaultdict(list)
    for r in rows:
        group = "{endpoint}/{mode}/{count}/{phase}".format(**r)
        values = dict(metrics(r))
        samples[group].append(values)
        if r['phase'].startswith('history'):
            pages[r['round'], group.rsplit('/', 1)[0]].append(values)
        if r['phase'] in ('live', 'gap') and r['count']:
            baseline = controls[r['round'], r['endpoint'], r['mode'], r['phase']]
            assert values.keys() == baseline.keys()
            samples[group + '-delta'].append({k: v - baseline[k] for k, v in values.items()})
    for (_, group), chunks in pages.items():
        skip = {'entries', 'entries_bytes', 'history_total', 'window_min'}
        sums = {k: sum(chunk[k] for chunk in chunks) for k in chunks[0] if k not in skip}
        samples[group + '/history-all'].append(sums)
    result = {}
    for group, records in sorted(samples.items()):
        stats = {}
        for field in records[0]:
            x = sorted(r[field] for r in records)
            stats[field] = dict(min=x[0], median=median(x), max=x[-1])
            if len(x) >= 100:
                stats[field]['p95'] = x[ceil(.95 * len(x))-1]
        result[group] = dict(n=len(records), metrics=stats)
    return result


def identity(args, cases):
    def output(*cmd, cwd=None):
        return subprocess.check_output(cmd, cwd=cwd, text=True).strip()

    files = [Path(__file__), BASE / 'watch/pi.mjs', BASE / 'watch/roam.mjs', BASE / 'pi-fixture.mjs',
             args.pi / 'package-lock.json', args.pi / 'packages/ai/dist/index.js',
             args.watch_dir / 'rustx.rs', args.watch_dir / 'client/encoding.mjs',
             args.watch_dir / 'client/bench.py', args.watch_dir / 'client/store.ts',
             BASE / 'fanout.py', BASE / 'run.py', BASE / 'oracle.py', BASE.parent / 'app-server-capacity.py',
             BASE.parent / 'session_cost.py', Path('web-console/pnpm-lock.yaml'),
             Path('web-console/src/client/app-server.ts'), Path('web-console/src/client/cold-reads.ts'),
             args.rustx_client,
             args.watch_dir / 'client/meter.c', args.watch_dir / 'client/meter.py',
             args.rustx_client.with_name('rustx-execution-client'), args.rustx_client.with_name('interactive-supervisor')]
    if any(endpoint == 'rustx-server' for endpoint, _, _ in cases):
        files.append(args.rustx_server)
    hashes = {}
    for path in files:
        with path.open('rb') as stream:
            hashes[str(path.resolve())] = file_digest(stream, 'sha256').hexdigest()
    return dict(rounds=args.rounds, seed=args.seed, cases=cases, sha256=hashes, python=sys.version,
                meter_client=args.meter_client, timing=args.timing, pi_window=args.pi_window,
                node=json.loads(output('node', '-p', 'JSON.stringify(process.versions)')),
                revisions={name: dict(head=output('git', 'rev-parse', 'HEAD', cwd=repo),
                                      dirty=bool(output('git', 'status', '--porcelain', cwd=repo)))
                           for name, repo in [('rustx', Path.cwd()), ('pi', args.pi)]})


def main():
    parser = argparse.ArgumentParser(description=__doc__)

    def absolute(value):
        return Path(value).resolve()

    for name in ('rustx-client', 'pi', 'out'):
        parser.add_argument('--' + name, required=True, type=absolute)
    parser.add_argument('--rustx-server', type=absolute, help='instrumented Host test executable')
    parser.add_argument('--watch-dir', type=absolute, default=BASE / 'watch')
    parser.add_argument('--rounds', type=int, default=10)
    parser.add_argument('--seed', type=int, default=782)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--timing', action='store_true',
                      help='disable Pi SQL instrumentation and omit the instrumented rustX Host')
    mode.add_argument('--meter-client', action='store_true',
                        help='use metered rustX and Execution Client binaries and save SQL, excluding timing comparisons')
    parser.add_argument('--pi-window', type=int, choices=(8, 50), default=8, help='8 matches visible history pages, 50 keeps native Roam sizes')
    parser.add_argument('--filter', type=re.compile, default='', help='regex on endpoint/mode/count, includes live controls')
    args = parser.parse_args()
    cases = [case for case in matrix(args.filter) if not args.timing or case[0] != 'rustx-server']
    if not args.rustx_server and any(e == 'rustx-server' for e, _, _ in cases):
        parser.error('Host cases require --rustx-server')
    if not __debug__ or args.rounds < 1 or not cases:
        parser.error('Enable assertions and select at least one case and one round')
    if args.meter_client and not any(side in WEB for side, _, _ in cases):
        parser.error('--meter-client needs Web client cases')
    metadata = identity(args, cases)
    args.out.mkdir(parents=True)
    (args.out / 'identity.json').write_text(json.dumps(metadata, indent=2) + '\n')
    rng = random.Random(args.seed)
    rows = []
    with (args.out / 'raw.jsonl').open('w') as raw:
        for n in range(1, args.rounds + 1):
            for case in rng.sample(cases, len(cases)):
                print(n, *case, flush=True)
                for row in sample(args, *case):
                    row['round'] = n
                    print(json.dumps(row), file=raw)
                    rows.append(row)
                raw.flush()
    (args.out / 'summary.json').write_text(json.dumps(summarize(rows), indent=2) + '\n')


if __name__ == '__main__':
    main()
