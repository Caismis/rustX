"""Build historical witnesses with python3 test-support/study/runtime/run.py history."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import time

from focus import focus

HERE = Path(__file__).resolve().parent
OUT = Path(os.environ.get('RUNTIME_STUDY', '/tmp/757audit/runtime-study')).resolve()
OUT.mkdir(parents=True, exist_ok=True)
BASE, HEAD = 'c23cfb615', 'da5a43e83'
FIX = {'690': '010491e12', '682': 'dd1031a9b', '158': 'd78183e4a'}
MCP = 'src/tools/mcp/connection.rs'
CAT = 'src/tools/mcp/connection/catalog_tests.rs'
WATCH = 'crates/execution-client/src/watch/config.rs'
CHILD = 'src/local_runtime/subagent_child.rs'
OLD = 'tests/scripted/issue138_subagent_conformance.rs'
BOUNDARY = 'tests/boundary/subagent/conformance.rs'
RACE = 'cancellation_and_drain_have_exactly_one_winning_cause'
ENV = dict(os.environ, CARGO_TARGET_DIR=str(OUT/'target'), CARGO_BUILD_JOBS='3',
           CARGO_PROFILE_TEST_DEBUG='0', RUSTUP_TOOLCHAIN='1.100.0', LC_ALL='C')


def git(*args):
    return sp.check_output(['git', *args], text=True).strip('\n')


def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, separators=(',', ':'), sort_keys=True) + '\n')


def command(key, cwd, args):
    log = OUT/f'{key}.log'
    usage = OUT/f'{key}.time'
    start = time.monotonic()
    with log.open('wb') as f:
        status = sp.run(['/usr/bin/time', '-o', usage, '-f', '%M', 'timeout', '-k', '5', '1200', *args],
                        cwd=cwd, env=ENV, stdout=f, stderr=sp.STDOUT).returncode
    result = dict(key=key, argv=list(map(str, args)), exit=status, elapsed_s=round(time.monotonic()-start, 4),
                  peak_kib=int(usage.read_text().splitlines()[-1]), log_sha256=sha(log))
    print(key, status, result['elapsed_s'], flush=True)
    return result, log.read_text(errors='replace')


def archive(ref):
    path = OUT/ref
    if not path.exists():
        path.mkdir()
        with sp.Popen(['git', 'archive', ref], stdout=sp.PIPE) as proc:
            sp.run(['tar', '-xm', '-C', path], stdin=proc.stdout, check=True)
            assert proc.wait() == 0
    return path


def source(ref, name):
    return sp.check_output(['git', 'show', f'{ref}:{name}'], text=True)


def witness(pr, text):
    if pr == '690':
        return text + '\n' + (HERE/'mcp.rs').read_text()
    if pr == '682':
        return text.rstrip()[:-1] + (HERE/'watch.rs.inc').read_text() + '}\n'
    start = text.index('async fn ' + RACE)
    stop = text.index('await_serve(wired.serve).await;', start) + len('await_serve(wired.serve).await;')
    setup = text[start:stop].replace(RACE, 'witness_158')
    return text + '\n#[tokio::test(flavor = "multi_thread", worker_threads = 4)]\n' + setup + '\n' + (HERE/'journal.rs.inc').read_text()


def change(cwd, name, text):
    path = cwd/name
    if text != path.read_text():
        path.write_text(text)


def build(key, ref, watch, changes):
    cwd = archive(ref)
    # Git archives preserve commit mtimes. Cargo can otherwise reuse an older
    # workspace dependency across two roots with the same package version.
    last = OUT/'workspace-ref'
    if not last.exists() or last.read_text() != ref:
        for path in cwd.glob('crates/*/src/lib.rs'):
            path.touch()
        (cwd/'src/lib.rs').touch()
        last.write_text(ref)
    if not watch and ref != '010491e12^':
        focus(cwd)
    for name, text in changes.items():
        change(cwd, name, text)
    package = 'rustx-execution-client' if watch else 'rustx'
    target = ['--bin', package] if watch else ['--lib']
    args = ['cargo', 'test', '--locked', *target, '-p', package, '--no-run', '--message-format=json']
    if CAT in changes:
        args += ['--features', 'mcp-fixture']
    row, log = command(key+'-build', cwd, args)
    row.update(ref=git('rev-parse', ref), lock=sha(cwd/'Cargo.lock'), files={n:sha(cwd/n) for n in changes})
    if row['exit'] == 0:
        executables = [json.loads(line)['executable'] for line in log.splitlines()
                       if line.startswith('{"reason":"compiler-artifact"') and json.loads(line).get('executable')]
        exe, = executables
        binary = OUT/key
        shutil.copy2(exe, binary)
        row['binary'] = sha(binary)
        inventory, listing = command(key+'-list', cwd, [binary, '--list'])
        assert inventory['exit'] == 0
        row['list_sha256'] = inventory['log_sha256']
        for pr in FIX:
            if f'witness_{pr}: test' in listing:
                observation, text = command(key+'-w'+pr, cwd, [binary, f'witness_{pr}', '--nocapture'])
                observation['output'] = text.strip()
                row['w'+pr] = observation
    save(OUT/(key+'.json'), row)


def historical(prs, build=build):
    for pr in prs:
        fix = FIX[pr]
        name = {'690':CAT, '682':WATCH, '158':OLD}[pr]
        for ref in [fix+'^', fix] + (['5ccc1bf24'] if pr == '158' else []):
            build('history-'+ref, ref, pr == '682', {name:witness(pr, source(ref, name))})


if __name__ == '__main__' and sys.argv[1] == 'history':
    historical(sys.argv[2:] or FIX)
