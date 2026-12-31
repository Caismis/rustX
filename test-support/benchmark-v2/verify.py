"""Audit public Benchmark v2 inputs without touching held-out data."""

import csv
from functools import cache
from hashlib import sha256
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def rows(name):
    with (HERE / name).open(encoding='utf-8') as stream:
        return list(csv.DictReader(stream, delimiter='\t'))


@cache
def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT)


def parent(commit):
    return git('rev-parse', '--verify', commit + '^').decode().strip()


def require(condition, subject):
    if not condition:
        raise SystemExit(f'Invalid Benchmark v2 input {subject}')


def check_feed(case):
    with tempfile.TemporaryDirectory() as tmp:
        for name in ('web-console/src/workspaces/file-observation.ts',
                     'web-console/test/file-observation-feed.test.ts'):
            path = Path(tmp) / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(git('show', f"{case['affected']}:{name}"))
        for patch in ('feed-witness.patch', case['reference']):
            subprocess.run(['git', 'apply', '--unidiff-zero', HERE / patch], cwd=tmp, check=True)


def main():
    files = {'README.md', 'public.tsv', 'evolution.tsv', 'sealed.tsv',
             'feed-reference.patch', 'feed-witness.patch'}
    expected = ''.join(f'{sha256((HERE / name).read_bytes()).hexdigest()}  {name}\n'
                       for name in sorted(files))
    require((HERE / 'SHA256SUMS').read_text() == expected, 'SHA256SUMS')
    with (HERE.parent / 'study/history.tsv').open() as stream:
        history = {number: sha for sha, number in csv.reader(stream, delimiter='\t')}
    cases = rows('public.tsv')
    require(len({r['case'] for r in cases}) == len(cases) == 44, 'case names')
    require(sum(r['track'] == '1' for r in cases) == 24, 'escape count')
    for row in cases:
        name, bad, fix = row['case'], row['affected'], row['reference']
        if name == 'feed':
            check_feed(row)
        elif row['track'] == '2':
            merge = history[row['source']]
            require(parent(fix) == bad and git('merge-base', merge, fix).decode().strip() == fix
                    and git('merge-base', parent(merge), fix).decode().strip() != fix, name)
        elif row['source'] == '415':
            require(bad == history['413'] and fix == history['416'], name)
        elif name == 'watch':
            require(git('merge-base', bad, fix).decode().strip() == bad, name)
        else:
            require(fix == history[row['source']] and bad == parent(fix), name)
    for task in rows('evolution.tsv'):
        if task['role'] == 'evolution':
            require(parent(task['revision_or_body_sha256']) == task['base_or_updated'], task['source'])
    print('Verified 24 public nominations, 20 branch fixes, evolution parents and registration digests.')


if __name__ == '__main__':
    main()
