import json
from pathlib import Path
import random
import re
import subprocess
import sys

from measure import COMBINED, digest, measure, save

SIGNAL = 'signal::loom_parent_cancel_and_child_grant_share_one_gate'
DISPATCH = 'late_predecessor_close_preserves_successor_dispatch_and_confirmation'
IMAGE = 'intersection_takes_each_tighter_limit'
RESPONSE = 'exact_boundary_and_unterminated_frame_are_bounded_before_parsing'


def compare(capture, bad):
    sys.path.insert(0, 'test-support')
    import verify_traces as v

    events = json.loads(Path(capture).read_text())
    if bad:
        source = Path(v.__file__).read_text()
        old = 'lane = data.index(value) + 1'
        assert source.count(old) == 1
        exec(compile(source.replace(old, 'lane = 1'), v.__file__, 'exec'), vars(v))
    v.compare('ExecutionTransport', DISPATCH, events)


def details(label, log):
    if label.endswith('-proof') and 'postcondition not satisfied' in log:
        return {'obligation': re.search(r'error: postcondition not satisfied\s+--> (\S+)', log)[1]}
    if label.startswith('image-injected') and label.endswith('-native'):
        return {'minimum': log.split('minimal failing input: ', 1)[1].split('successes:', 1)[0].strip()}
    return {}


def run(out):
    root = out / 'tree'
    root.mkdir(parents=True)
    with subprocess.Popen(['git', 'archive', COMBINED], stdout=subprocess.PIPE) as archive:
        subprocess.run(['tar', '-xm', '-C', root], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    rng = random.Random(757)
    records = []

    def check(label, cmd, *, diagnostic=None, **env):
        row, log = measure(root, out, label, cmd, PROPTEST_RNG_SEED='757', PROPTEST_CASES='512', **env)
        row['command'] = [part.replace(str(out), '$OUT').replace(str(Path(__file__)), 'controls.py')
                          for part in row['command']]
        row['env'] = env
        row['checks'] = dict(re.findall(r'^test (\S+) \.\.\. (ok|FAILED)$', log, re.M))
        if label.endswith('-loom') and row['exit'] and f"thread '{SIGNAL}'" in log and 'SIGABRT' in log:
            row['checks'][SIGNAL] = 'aborted'
        row['diagnostics'] = [line[:240] for line in log.splitlines() if re.search(
            r'first unmatched prefix 7:|Causality violation:|postcondition not satisfied|verification results::|negative control rejected|^test result:|^minimal failing input:', line)]
        row.update(details(label, log))
        records.append(row)
        save(out / 'controls.json', records)
        if diagnostic:
            assert row['exit'] not in (0, 'timeout') and diagnostic in log, log[-1000:]
        else:
            assert row['exit'] == 0, log[-1000:]
        return log, set(row['checks'])

    cargo = ['cargo', 'test', '--locked', '--lib', '-p']
    for i in (1, 2):
        native, _ = check(f'dispatch-{i}', [*cargo, 'rustx-execution-server', '--all-features',
                          DISPATCH, '--', '--nocapture', '--test-threads=1'], RUSTX_TLC_TRACE='1')
        assert 'test result: ok. 1 passed;' in native
        capture = out / f'events-{i}.json'
        events = [json.loads(s.split('TLC_OBS ', 1)[1]) for s in native.splitlines() if 'TLC_OBS ' in s]
        save(capture, events)
        for state in rng.sample(['clean', 'injected'], 2):
            log, _ = check(f'projection-{i}-{state}', ['python3', Path(__file__).resolve(), capture, state],
                           diagnostic='first unmatched prefix 7:' if state == 'injected' else None)
            assert state == 'injected' or 'matched 9' in log
            records[-1]['capture'] = events

    mutations = [
        ('gate', 'crates/process-supervisor/src/signal.rs', 'commit_gate: self.commit_gate.clone()',
         'commit_gate: std::sync::Arc::default()'),
        ('image', 'crates/rustx-types/src/model/images/budget.rs', 'self.max_tokens.min(other.max_tokens)',
         'self.max_tokens.max(other.max_tokens)'),
        ('charge', 'crates/rustx-types/src/model/adapter/response_budget.rs',
         'used <= limit && bytes <= limit - used', 'bytes <= limit && used < limit - bytes'),
    ]
    for label, path, before, after in mutations:
        file = root / path
        original = file.read_text()
        assert original.count(before) == 1
        try:
            for state in rng.sample(['clean', 'injected'], 2):
                fault = state == 'injected'
                file.write_text(original.replace(before, after) if fault else original)
                for i in (1, 2):
                    key = f'{label}-{state}-{i}'
                    if label == 'gate':
                        check(key + '-stage', ['python3', 'test-support/prepare_native_tests.py',
                              '--', *cargo, 'rustx-process-supervisor', '--no-run'])
                        cmd = [*cargo, 'rustx-process-supervisor', '--']
                        _, ids = check(key + '-native', [*cmd, 'signal', 'cancellation', '--test-threads=1'])
                        assert len(ids) == 19
                        check(key + '-loom', [*cmd, '--exact', SIGNAL], RUSTFLAGS='--cfg rustx_loom',
                              diagnostic='Causality violation: Concurrent read and write' if fault else None)
                    else:
                        test = IMAGE if label == 'image' else RESPONSE
                        group = 'model::images::' if label == 'image' else 'model::adapter::response_budget::tests::'
                        cmd = [*cargo, 'rustx-types', '--all-features', '--', group]
                        _, ids = check(key + '-native', cmd, diagnostic=test + ' ... FAILED' if fault else None)
                        assert ids
                        if label == 'image':
                            _, retained = check(key + '-fixed', [*cmd, '--skip', IMAGE])
                            assert ids - retained == {'model::images::budget::tests::' + IMAGE} and retained < ids
                        log, _ = check(key + '-proof', ['cargo', '+1.100.1', 'verus', 'verify',
                            '--fwd-verus-args-to', 'roots', '--locked', '-p', 'rustx-types', '--features',
                            'rustx-types/vstd', '--lib', '--', '--no-cheating'],
                            diagnostic='postcondition not satisfied' if fault else None,
                            CARGO_TARGET_DIR='target/verus')
                        assert (fault and path in log) or (not fault and '11 verified, 0 errors' in log)
                    records[-1]['source'] = digest(file)
                    save(out / 'controls.json', records)
        finally:
            file.write_text(original)


if __name__ == '__main__':
    if len(sys.argv) == 3:
        compare(sys.argv[1], sys.argv[2] == 'injected')
    else:
        run(Path(sys.argv[1]).resolve())
