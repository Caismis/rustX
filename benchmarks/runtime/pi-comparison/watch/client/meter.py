"""Parse records written by meter.c in private benchmark homes."""
import json
from pathlib import Path


WORK = ('vm', 'sort', 'fullscan', 'rows', 'payload_bytes', 'trigger_traces')


def counts():
    return dict(select=0, dml=0, txn=0, commit=0, pragma=0, other=0,
                vm_all=0, rows_all=0, select_payload_bytes=0, **dict.fromkeys(WORK, 0))


def add(total, kind, work):
    total[kind] += 1
    if kind == 'commit':
        total['txn'] += 1
    total['vm_all'] += work['vm']
    total['rows_all'] += work['rows']
    if kind == 'select':
        total['select_payload_bytes'] += work['payload_bytes']
    for key in WORK:
        if key == 'vm' and kind not in ('select', 'dml'):
            continue
        if key == 'rows' and kind != 'select':
            continue
        total[key] += work[key]


def category(sql):
    verb = sql.split(None, 1)[0].upper().rstrip(';')
    if verb in ('SELECT', 'WITH'):
        return 'select'
    if verb in ('INSERT', 'UPDATE', 'DELETE', 'REPLACE'):
        return 'dml'
    if verb in ('END', 'COMMIT'):
        return 'commit'
    if verb in ('BEGIN', 'ROLLBACK', 'SAVEPOINT', 'RELEASE'):
        return 'txn'
    return 'pragma' if verb == 'PRAGMA' else 'other'


class Meter:
    def __init__(self, root, evidence):
        self.path = root / '.local/share/.rustx-bench-sql'
        self.path.parent.mkdir(parents=True)
        self.path.touch()
        self.offset = 0
        self.evidence = evidence

    def begin(self):
        self.offset = self.path.stat().st_size

    def records(self, *, startup=False, offset=None, end=None):
        with self.path.open('rb') as log:
            log.seek(offset if offset is not None else (0 if startup else self.offset))
            size = -1 if end is None else end - log.tell()
            fields = log.read(size).decode().split('\0')
        assert fields.pop() == '' and len(fields) % 5 == 0
        return zip(*[iter(fields)] * 5, strict=True)

    def check_processes(self, server):
        # The Linux Execution Client runs in its own PID namespace.
        pids = {int(pid) for pid, *_ in self.records(startup=True)}
        assert server in pids and pids - {server}, f'check both metered binaries, traced {pids}'

    def finish(self, row):
        totals = dict(conversation=counts(), other=counts())
        databases = {}
        workers = dict(conversation=counts(), other=counts())
        threads = []
        statements = []
        measurements = []
        end = self.path.stat().st_size
        for pid, filename, sql, raw, thread in self.records(end=end):
            work = dict(zip(WORK, map(int, raw.split()), strict=True))
            name = Path(filename).name
            group = 'conversation' if name == 'store.sqlite' else 'other'
            kind = category(sql)
            add(totals[group], kind, work)
            if thread == 'rustx-search-backfill'[:15]:
                add(workers[group], kind, work)
            db = databases.setdefault(name, counts())
            add(db, kind, work)
            if self.evidence:
                threads.append(thread)
                measurements.append(work)
                statements.append([int(pid), name, sql.strip()])
        if row['phase'] in ('live', 'gap', 'warm'):
            c = totals['conversation']
            assert c['select'] and c['dml'] and c['txn'] >= 2, (totals, databases)
        if (offset := row.pop('at_endpoint', None)) is not None:
            assert self.offset <= offset <= end
            row['after_endpoint'] = dict(conversation=counts(), other=counts())
            for _, filename, sql, raw, _ in self.records(offset=offset, end=end):
                name = 'conversation' if Path(filename).name == 'store.sqlite' else 'other'
                work = dict(zip(WORK, map(int, raw.split()), strict=True))
                add(row['after_endpoint'][name], category(sql), work)
        if self.evidence:
            with open(self.evidence, 'a') as out:
                print(json.dumps(dict(tier=row.get('tier', 'client'), mode=row['mode'], count=row['count'], phase=row['phase'],
                                      statements=statements, work=measurements, threads=threads)), file=out)
        row.update(sql=totals, search_worker=workers, databases=[dict(name=k, **v) for k, v in sorted(databases.items())])
