from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
import random
import re
import shutil
import subprocess
import sys

from measure import COMBINED, digest, measure, save

TARGETS = ['incremental_utf8', 'code_mode_wire', 'execution_protocol', 'text_edits', 'model_response']


def minimum_failure(output):
    start = output.index('panicked at fuzz_targets/incremental_utf8.rs:')
    return output[start:].splitlines()[:4]


def run(out):
    out.mkdir(parents=True)
    source = out / 'tree'
    source.mkdir()
    with subprocess.Popen(['git', 'archive', COMBINED], stdout=subprocess.PIPE) as archive:
        subprocess.run(['tar', '-xm', '-C', source], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    corpus = source / 'fuzz/corpus'
    logs = out / 'logs'
    build = ['cargo', '+nightly', 'fuzz', 'build']
    results = {'revision': COMBINED, 'lock': digest(source / 'fuzz/Cargo.lock'),
               'tools': [subprocess.check_output(cmd.split(), text=True).strip() for cmd in
                         ['rustc +nightly --version', 'cargo +nightly fuzz --version']],
               'inputs': {str(p.relative_to(corpus)): digest(p) for p in sorted(corpus.glob('*/*'))},
               'runs': []}
    assert len(results['inputs']) == 11
    runs = results['runs']

    def setup(prefix):
        for suffix, cmd in [('build', build), ('native', ['cargo', 'test', '--locked', '-p',
                'rustx-process-supervisor', '--lib', 'output_text::tests::'])]:
            row, text = measure(source, logs, f'{prefix}-{suffix}', cmd, limit=3600)
            row['checks'] = re.findall(r'^test (\S+) ... ok$', text, re.M)
            runs.append(row)
            assert row['exit'] == 0 and (suffix == 'build' or row['checks']), text[-1000:]

    def search(task):
        target, rep, control = task
        label = f'{target}-{rep}' + ('-injected' if control else '')
        binary = source / 'fuzz/target/x86_64-unknown-linux-gnu/release' / target
        folder = out / label
        inputs = folder / 'corpus'
        shutil.copytree(corpus / target, inputs)
        common = [str(binary), '-seed=757', '-max_len=4096', f'-artifact_prefix={folder}/']
        records = []
        for stage, args in [('replay', sorted(inputs.iterdir())),
                            ('search', [inputs, '-max_total_time=900'])]:
            row, text = measure(source, logs, label + '-' + stage, common + args)
            row['command'] = [p.replace(str(out), '$OUT') for p in row['command']]
            row['binary'] = digest(binary)
            row['terminal'] = [s for s in text.splitlines() if 'DONE ' in s or 'panicked at' in s
                               or 'Test unit written to' in s or s.startswith('Done ')][-4:]
            records.append(row)
            save(folder/'results.json', records)
            if row['exit'] and not control:
                row['artifacts'] = {p.name: digest(p) for p in sorted(folder.iterdir())
                                    if p.is_file() and p.name != 'results.json'}
                save(folder/'results.json', records)
                break
            if stage == 'replay':
                assert row['exit'] == 0 and all(f'Executed {p}' in text for p in args), text[-1000:]
            elif control:
                assert row['exit'] != 0 and 'assertion `left == right` failed' in text, text[-1000:]
                assert any(b'\xdf' in path.read_bytes() for path in folder.glob('crash-*'))
                minimum = folder / 'minimal'
                minimum.write_bytes(b'\xdf')
                replay, output = measure(source, logs, label + '-minimum', common + [minimum])
                replay['command'] = [p.replace(str(out), '$OUT') for p in replay['command']]
                replay['inputHex'] = 'df'
                replay['diagnostic'] = minimum_failure(output)
                records.append(replay)
                save(folder/'results.json', records)
                assert replay['exit'] != 0 and 'assertion `left == right` failed' in output
            else:
                assert row['exit'] == 0 and 'DONE ' in text, text[-1000:]
        return records

    setup('clean')
    rng = random.Random(757)
    for rep in (1, 2):
        order = TARGETS.copy()
        rng.shuffle(order)
        with ThreadPoolExecutor(max_workers=5) as pool:
            pending = {pool.submit(search, (t, rep, False)): t for t in order}
            for future in as_completed(pending):
                try:
                    runs.extend(future.result())
                except (AssertionError, OSError) as error:
                    runs.append(dict(id=f'{pending[future]}-{rep}-incomplete', exit='incomplete', detail=str(error)))
                save(out / 'fuzz.json', results)
    decoder = source / 'crates/process-supervisor/src/output_text.rs'
    text = decoder.read_text()
    assert text.count('if pending.is_empty() {') == 1
    decoder.write_text(text.replace('if pending.is_empty() {', 'if pending.is_empty() || pending == [0xdf] {'))
    results['controlSha256'] = digest(decoder)
    setup('injected')
    for rep in (1, 2):
        runs.extend(search((TARGETS[0], rep, True)))
        save(out / 'fuzz.json', results)
    failures = [r['id'] for r in runs if r['exit'] and '-injected-' not in r['id']]
    if failures:
        raise SystemExit(f'Inspect saved logs and artifacts before scoring: {failures}')


if __name__ == '__main__':
    run(Path(sys.argv[1]).resolve())
