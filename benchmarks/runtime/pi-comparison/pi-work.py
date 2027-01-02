"""Measure warm in-process Pi SQLite work. No HTTP, clock or replay of captured SQL."""
import argparse
from collections import Counter, defaultdict
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile

import wal_pages

from oracle import MARKER, file_access, access_events

PI = 'd5c6ac060b2949b62a0ff274da7e27fb10ed0cbb'
WORKER = Path(__file__).resolve().with_suffix('.mjs')


def classify(row):
    events = row['events']
    tables = defaultdict(Counter)
    templates = Counter()
    boundaries = []
    active = None
    prepares = 0
    for event in events:
        method, sql = event['method'], event['sql']
        if method == 'prepare':
            prepares += 1
            continue
        templates[sql] += 1
        if method == 'exec':
            if sql == 'BEGIN IMMEDIATE':
                assert active is None
                active = []
            else:
                assert sql == 'COMMIT' and active, (sql, active)
                boundaries.append(active)
                active = None
            continue
        # Pinned Pi uses single-table reads and DML. Reject new shapes for review.
        assert ';' not in sql and event['steps'] > 0
        read = method in ('get', 'all')
        pattern = r'SELECT .*? FROM ' if read else r'(?:INSERT (?:OR REPLACE )?INTO|DELETE FROM|UPDATE) '
        match = re.match(pattern + r'"?([\w.:]+)"? ', sql)
        assert match and (read or (method == 'run' and active is not None)), event
        table = tables[match[1]]
        table['reads' if read else 'dml'] += 1
        table['returned' if read else 'changed'] += event['rows']
        table['statement_steps'] += event['steps']
        if match[1].endswith('tasks') and not read:
            assert len(event['tasks']) == event['rows']
            active.extend(event['tasks'])
    assert active is None and len(boundaries) == row['transactions'] == row['commits'] > 0
    assert row['wal_bytes'] == 32 + row['frames'] * (24 + row['page_bytes'])
    assert sum(t['changed'] for t in tables.values()) == row['changes']
    totals = {k: sum(t[k] for t in tables.values()) for k in ('reads', 'dml', 'returned', 'statement_steps')}
    totals.update(prepares=prepares, statements=templates.total(), templates=len(templates))
    assert totals['statements'] == totals['reads'] + totals['dml'] + 2 * row['transactions']
    totals.update({k: v for k, v in row.items() if type(v) is int})
    return dict(totals=totals, tables=tables, phases=boundaries,
                sql=templates, request_lengths=row['request_lengths'])


def sample(pi, out, side, mode, n, pages=False):
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        note = Path(tmp) / 'work' / 'note.txt'
        note.parent.mkdir()
        note.write_text(MARKER)
        env = {'PATH': os.environ['PATH'], 'HOME': tmp, 'TMPDIR': tmp}
        if pages:
            env['METER_PAGES'] = tmp
        with file_access(note) as fd:
            raw = subprocess.check_output(
                ['node', '--conditions=source', WORKER, pi, side, mode, MARKER],
                cwd=tmp, timeout=90, env=env)
            row = json.loads(raw)
            row['file_events'] = access_events(fd)
        if pages:
            wal_pages.report(tmp, row, out / f'{side}-{mode}-{n}.pages.json')
    (out / f'{side}-{mode}-{n}.json').write_text(json.dumps(row, indent=2) + '\n')
    assert ('access' in row['file_events']) == (mode == 'read'), row['file_events']
    assert (row['side'], row['mode']) == (side, mode)
    return classify(row)


def summarize(rows):
    result = {field: rows[0][field] for field in ('tables', 'sql', 'phases', 'request_lengths')}
    for row in rows:
        for field in ('sql', 'phases', 'request_lengths'):
            assert row[field] == result[field], (field, row[field], result[field])
        for table in result['tables']:
            for field in ('reads', 'dml', 'returned', 'changed'):
                assert row['tables'][table][field] == result['tables'][table][field]
    result['tables'] = {name: {k: v for k, v in counts.items() if k != 'statement_steps'}
                        for name, counts in result['tables'].items()}
    result['counts'] = {}
    for k in rows[0]['totals']:
        values = [r['totals'][k] for r in rows]
        result['counts'][k] = (values[0] if min(values) == max(values) else
                               dict(min=min(values), median=statistics.median(values), max=max(values)))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pi', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--pages', action='store_true')
    parser.add_argument('--runs', type=int, default=10)
    args = parser.parse_args()
    if not __debug__ or args.runs < 1:
        parser.error('Enable Python assertions and request at least one run')
    pi, out = args.pi.resolve(), args.out.resolve()
    assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=pi, text=True).strip() == PI
    assert not subprocess.check_output(['git', 'status', '--porcelain'], cwd=pi)
    out.mkdir(parents=True)
    versions = subprocess.check_output(['node', '-p', 'JSON.stringify(process.versions)'], text=True)
    metadata = dict(pi=PI, runs=args.runs, node=json.loads(versions))
    metadata['sha256'] = {f.name: sha256(f.read_bytes()).hexdigest() for f in (
        WORKER, WORKER.with_name('pi-fixture.mjs'), Path(wal_pages.__file__), Path(__file__), WORKER.with_name('oracle.py'), pi / 'package-lock.json',
        pi / 'packages/ai/dist/index.js')}
    (out / 'identity.json').write_text(json.dumps(metadata, indent=2))
    report = {}
    for mode in ('text', 'probe', 'read'):
        for side in ('durable', 'roam'):
            rows = [sample(pi, out, side, mode, i, args.pages) for i in range(args.runs)]
            report[f'{side}-{mode}'] = summarize(rows)
            print(side, mode, report[f'{side}-{mode}']['counts'], flush=True)
    (out / 'summary.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
