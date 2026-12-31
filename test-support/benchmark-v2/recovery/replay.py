"""Replay the registered recovery case in fresh source directories."""

import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from rust_witness import PORT, digest, revisions

SOURCE = 'tests/subagent/end_to_end.rs'
TEST = 'end_to_end::recovery_witness'
ARMS = revisions('recovery')


def witness(port):
    # Reuse only the gated crash and durable reopen through the identity checks.
    base = PORT if port else ARMS['affected']
    code = subprocess.check_output(['git', 'show', f'{base}:{SOURCE}'], text=True)
    start = 'hard_parent_death_recovery' if port else 'hard_parent_death_terminates_child_and_recovery_is_idempotent'
    body = code.split(f'async fn {start}(', 1)[1].split('{', 1)[1]
    end = 'assert_eq!(agent.activation_id, activation_id);'
    body = body[:body.index(end) + len(end)]
    if port:
        body = body[:body.index('    if kill_child_without_drain {')] + body[body.index('    // This is an actual abrupt'):]
    adapter = (HERE / ('port.rs' if port else 'history.rs')).read_text()
    checks = (HERE / 'witness.rs').read_text().replace('    let (waited, shutdown) = observe_settlement(recovered, agent_id).await;\n', adapter)
    return ('\n#[tokio::test(flavor = "multi_thread", worker_threads = 4)]\nasync fn recovery_witness() {' + body + '\n' + checks).encode()


def check(row):
    side = row['side']
    assert row['revision'] == ARMS[side]
    assert row['witness'] == digest(witness(ARMS[side] == PORT))
    assert row['patch'] == (digest((HERE / 'fault.patch').read_bytes()) if side == 'fault' else None)
    for path in ('Cargo.lock', SOURCE):
        assert row[path] == digest(subprocess.check_output(['git', 'show', f'{ARMS[side]}:{path}']))
    command = row['command']
    cargo = ['cargo', 'test', '--locked', '-j4', '-p', 'rustx', '--test', 'subagent']
    if not row['step']:
        assert row['exit'] == 0 and command == [*cargo, '--no-run']
        return
    args = ['--exact', TEST, '--nocapture']
    if side == 'fault' and Path(command[0]).name.startswith('subagent-'):
        assert command[1:] == args
    else:
        assert command == [*cargo, '--', *args]
    log = row['log']
    assert digest(log.encode()) == row['output'] and 'running 1 test' in log
    processes = re.findall(r'^RECOVERY parent=([1-9]\d*) child=([1-9]\d*) ', log, re.MULTILINE)
    assert len(processes) == 1 and processes[0][0] != processes[0][1]
    faulty = side in ('affected', 'fault')
    state = {'affected': 'Stopping', 'fault': 'Unavailable'}.get(side, 'Inactive')
    ok = str(not faulty).lower()
    assert f'interrupted=true state={state} released={ok} wait={ok} shutdown={ok}' in log
    assert row['exit'] == (101 if faulty else 0)
    assert f"test {TEST} ... {'FAILED' if faulty else 'ok'}" in log
    assert log.count('panicked at') == int(faulty)
    assert ('recovered child did not settle' in log) == faulty


def replay(out, side):
    rev = ARMS[side]
    port = rev == PORT
    src = out / side
    src.mkdir(parents=True)
    paths = ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'src', 'tests', 'schemas', 'examples']
    if port:
        paths.append('crates')
    with subprocess.Popen(['git', 'archive', rev, *paths], stdout=subprocess.PIPE) as archive:
        subprocess.run(['tar', '-xm', '-C', src], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    patch = None
    if side == 'fault':
        patch = (HERE / 'fault.patch').read_bytes()
        subprocess.run(['git', 'apply', '-'], input=patch, cwd=src, check=True)
    code = witness(port)
    meta = {path: digest((src / path).read_bytes()) for path in ('Cargo.lock', SOURCE)}
    with (src / SOURCE).open('ab') as stream:
        stream.write(code)
    env = dict(os.environ, CARGO_BUILD_JOBS='4', CARGO_INCREMENTAL='0', CARGO_PROFILE_TEST_DEBUG='0', RUSTUP_TOOLCHAIN='1.100.0')
    env['CARGO_TARGET_DIR'] = str(Path(env.get('CARGO_TARGET_DIR', out / 'target')).resolve())
    if side == 'fault':
        # Both port arms use the same companion binaries from the pinned workspace.
        stage = ['cargo', 'build', '--locked', '-j4', '--profile', 'test', '--bins',
                 '-p', 'rustx-execution-client', '-p', 'rustx-process-supervisor',
                 '-p', 'rustx-code-mode-worker']
        with (out / 'stage.log').open('wb') as log:
            subprocess.run(['timeout', '1200', *stage], cwd=src, env=env, stdout=log,
                           stderr=subprocess.STDOUT, check=True)
    for step in range(3):
        command = ['cargo', 'test', '--locked', '-j4', '-p', 'rustx', '--test', 'subagent']
        command += ['--', '--exact', TEST, '--nocapture'] if step else ['--no-run']
        start = time.monotonic()
        rss = out / f'{side}-{step}.rss'
        result = subprocess.run(['/usr/bin/time', '-q', '-o', rss, '-f', '%M', 'timeout', '1200', *command], cwd=src, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        elapsed = time.monotonic() - start
        (out / f'{side}-{step}.log').write_bytes(result.stdout)
        row = dict(meta, side=side, revision=rev, step=step, command=command, witness=digest(code), patch=digest(patch) if patch else None, exit=result.returncode, seconds=round(elapsed, 3), peak_kib=int(rss.read_text()), output=digest(result.stdout))
        if step:
            row['log'] = result.stdout.decode()
        with (out / 'runs.jsonl').open('a') as stream:
            print(json.dumps(row), file=stream)
        print(side, step, result.returncode, flush=True)
        check(row)


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if len(sys.argv) > 1:
        for side in ARMS:
            replay(Path(sys.argv[1]).resolve(), side)
    else:
        rows = (HERE / 'runs.jsonl').read_text().splitlines()
        for line, pair in zip(rows, ((s, i) for s in ARMS for i in range(3)), strict=True):
            row = json.loads(line)
            assert (row['side'], row['step']) == pair
            check(row)
        print('Verified recovery observations')
