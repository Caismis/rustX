from pathlib import Path
from random import Random
import sys

from controls import IMAGE, details
from measure import digest, measure, save


def replay(out):
    tree = out / 'tree'
    source = tree / 'crates/rustx-types/src/model/images/budget.rs'
    seed = tree / 'crates/rustx-types/proptest-regressions/model/images/budget.txt'
    original = source.read_text()
    mutation = original.replace('self.max_tokens.min(other.max_tokens)', 'self.max_tokens.max(other.max_tokens)')
    assert original != mutation
    saved = seed.read_bytes()
    results = []
    rng = Random(757)
    try:
        for rep in (1, 2):
            for fault in rng.sample([False, True], 2):
                source.write_text(mutation if fault else original)
                for mode in ('draws', 'fixed', 'replay'):
                    if mode == 'replay':
                        seed.write_bytes(saved)
                    else:
                        seed.unlink(missing_ok=True)
                    cmd = ['cargo', 'test', '--locked', '--lib', '-p', 'rustx-types', '--all-features', '--', 'model::images::']
                    if mode == 'fixed':
                        cmd.extend(['--skip', IMAGE])
                    name = f'image-{rep}-{int(fault)}-{mode}'
                    row, log = measure(tree, out/'images', name, cmd, PROPTEST_RNG_SEED='757',
                                       PROPTEST_CASES='0' if mode == 'replay' else '512', PROPTEST_MAX_SHRINK_ITERS='2048')
                    row.update(rep=rep, fault=fault, mode=mode, source=digest(source),
                               checks={line.split()[1]: line.split()[-1] for line in log.splitlines()
                                       if line.startswith('test model::images::')})
                    results.append(row)
                    if fault and mode != 'fixed':
                        row.update(details('image-injected-1-native', log))
                        row['seed'] = next(line for line in seed.read_text().splitlines() if line.startswith('cc '))
                    save(out/'images.json', results)
                    assert len(row['checks']) == (10 if mode == 'fixed' else 11)
                    assert row['exit'] == (101 if fault and mode != 'fixed' else 0), log[-800:]
    finally:
        seed.write_bytes(saved)
        source.write_text(original)


if __name__ == '__main__':
    replay(Path(sys.argv[1]).resolve())
