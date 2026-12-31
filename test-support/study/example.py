from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent / 'client'))
from run import ALL, WORK, web_build, web_run
from audit import CAPACITY, GENERATED, RETRY, inventory, load


if __name__ == '__main__':
    if len(sys.argv) != 2 or not WORK.is_dir() or any(WORK.iterdir()):
        sys.exit('Pass an empty scratch directory')
    for revision, expected in [('8e07ae251', 1), ('8092a9e80', 0)]:
        web_build(revision)
        row = web_run(revision, False, '658', 'witness', 'external')
        assert row['exit'] == expected and (CAPACITY in row['log']) == bool(expected), row['log']
        assert list(row['tests'].values()) == ['passed', 'failed' if expected else 'passed']
        print(revision, row['tests'])
    web_build(ALL)
    data = load('web')
    expected_ids = {r['arm']: inventory(data, r) for r in data['runs'] if r['mode'] == 'retention'}
    for family in ('658', 'synthetic'):
        for faulty in (False, True):
            observed = {}
            for arm in ('combined', 'omit'):
                row = web_run(ALL, faulty, family, 'retention', arm)
                observed[arm] = set(row['tests'])
                assert observed[arm] == expected_ids[arm]
                expected = {RETRY} if family == '658' else ({GENERATED} if arm == 'combined' else set())
                failures = {name for name, result in row['tests'].items() if result != 'passed'}
                assert failures == (expected if faulty else set()) and row['exit'] == int(bool(failures)), row['log']
                if failures:
                    assert (CAPACITY if family == '658' else '648164611') in row['log']
                print(family, 'faulty' if faulty else 'clean', arm, len(observed[arm]), sorted(failures))
            assert observed['omit'] == observed['combined'] - {GENERATED}
