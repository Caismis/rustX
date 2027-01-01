"""Attribute frames in the meters' fresh, truncated WAL by committed b-tree owner."""
from collections import Counter
from contextlib import closing
import json
from pathlib import Path
import sqlite3
from struct import unpack_from


def owners(path):
    with closing(sqlite3.connect(path.as_uri() + '?immutable=1', uri=True)) as db:
        # dbstat includes overflow pages and omits free and pointer-map pages.
        return {page: (kind or 'schema', name) for page, name, kind in db.execute(
            'SELECT pageno, d.name, s.type FROM dbstat AS d '
            'LEFT JOIN sqlite_schema AS s ON d.name = s.name AND s.rootpage > 0')}


def report(directory, row, output):
    # Only modify a disposable copy. Reopen after every commit to invalidate caches.
    path = Path(directory).resolve() / 'base'
    wal = path.with_name('frames').read_bytes()
    size, = unpack_from('>I', wal, 8)
    assert size == row['page_bytes'] and len(wal) == row['wal_bytes']
    stride = 24 + size
    assert len(wal) == 32 + row['frames'] * stride
    previous = owners(path)
    seen = previous.copy()
    commits = []
    counts = Counter()
    pending = []
    for offset in range(32, len(wal), stride):
        page, end = unpack_from('>II', wal, offset)
        assert page and wal[offset + 8:offset + 16] == wal[16:24]
        pending.append((page, offset))
        if not end:
            continue
        with path.open('r+b') as db:
            for number, start in pending:
                db.seek((number - 1) * size)
                db.write(wal[start + 24:start + stride])
            db.truncate(end * size)
        current = owners(path)
        frames = []
        for number, _ in pending:
            owner = current.get(number)
            if owner is None:
                state = 'unknown'
            elif number in seen and previous.get(number) != owner:
                state = 'reused'
            elif number not in previous:
                state = 'allocated'
            else:
                state = 'retained'
            kind, name = owner or ('unknown', None)
            counts[(kind, name)] += 1
            frames.append(dict(page=number, kind=kind, name=name, state=state))
        commits.append(frames)
        previous = current
        seen.update(current)
        pending.clear()
    assert not pending and len(commits) == row['commits']
    totals = [dict(kind=k, name=n, frames=c, bytes=c * stride)
              for (k, n), c in counts.most_common()]
    result = dict(sqlite=sqlite3.sqlite_version, page_bytes=size, wal_bytes=len(wal),
                  header_bytes=32, totals=totals, commits=commits)
    output.write_text(json.dumps(result, indent=2) + '\n')
