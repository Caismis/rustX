from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

from measure import BASE, COMBINED, save

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REPORTS = ['docs/verification', 'test-support/study']
REVIEWED = '62c9786037d0b0ca685449ddcaddec1a23825ade'
DELIVERY = '0802e2324eb0f6ac6b5df706073d13fb392e617c'
PUBLISHED = '614a979c0392e405a819b1e1f088e01d46262a98'


def git(*args):
    return subprocess.check_output(['git', *args], cwd=ROOT)


def scope():
    paths = ['.', *[':!'+p for p in REPORTS]]
    changed = git('diff', '--name-only', REVIEWED, DELIVERY, '--', *paths).decode().splitlines()
    assert not changed, changed
    updated = git('diff', '--name-only', COMBINED, REVIEWED).decode().splitlines()
    assert updated == ['web-console/test/e2e/client-properties.spec.ts', 'web-console/test/fleet.test.tsx',
                       'web-console/test/settings.test.tsx']
    entries = git('ls-tree', '-rz', REVIEWED).split(b'\0')
    common = [entry for entry in entries if entry and entry.split(b'\t', 1)[1].decode() not in updated and not any(
        entry.split(b'\t', 1)[1].decode().startswith(p + '/') for p in REPORTS)]
    inputs = git('ls-tree', '-rz', PUBLISHED, '--', 'test-support/study').split(b'\0')
    frozen = {}
    for entry in filter(None, inputs):
        path = entry.split(b'\t', 1)[1].decode()
        data = git('show', f'{PUBLISHED}:{path}')
        frozen[path] = sha256(data).hexdigest()
        assert (ROOT / path).read_bytes() == data, path
    assert frozen['test-support/study/cases.tsv'] == '7f9cfacd766ceb062923fee75d74cfec1db66d277e057b825c74578be62d8de6'
    retested = {p: sha256(git('show', f'{DELIVERY}:{p}')).hexdigest() for p in updated}
    browser = retested['web-console/test/e2e/client-properties.spec.ts']
    mixed = json.loads((HERE / 'results/mixed.json').read_text())
    assert [r['source'] for r in mixed if 'source' in r] == [browser] * 4
    return {'baseline': BASE, 'combined': COMBINED, 'reviewed': REVIEWED,
            'retested': retested, 'unchangedPaths': len(common),
            'unchangedTreeSha256': sha256(b'\0'.join(common)).hexdigest(),
            'exclusions': REPORTS, 'cohortCommitAfterRebase': PUBLISHED, 'frozen': frozen}


if __name__ == '__main__':
    path = HERE / 'results/scope.json'
    observed = scope()
    if sys.argv[1:] == ['--record']:
        save(path, observed)
    assert json.loads(path.read_text()) == observed
    print('Verified', observed['unchangedPaths'], 'paths and', len(observed['frozen']), 'frozen inputs')
