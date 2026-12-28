"""Diagnose the fourth native wait in the clean trace.py binary on Linux."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


TEST = 'watch::config::tests::real_native_watcher_handles_in_place_directory_replacement_and_atomic_file_saves'
SKILLS = '.agents/skills'
CHILD = SKILLS + '/new-skill'
BINARY = Path(sys.argv[1]).resolve()
COMMAND = [BINARY, '--exact', '--test-threads=1', TEST, '--nocapture']


def snapshot(pid, work):
    # Match the test's inotify instance by workspace inode. Ignore unrelated FDs.
    root, = work.glob('.tmp*')
    assert (root / CHILD / 'SKILL.md').read_bytes() == b'# Skill'
    paths = ['.', '.agents', SKILLS, SKILLS + '.old', CHILD]
    for fd in Path(f'/proc/{pid}/fdinfo').iterdir():
        watches = re.findall(r'^inotify wd:([\da-f]+) ino:([\da-f]+) ', fd.read_text(), re.M)
        by_inode = {int(ino, 16): int(wd, 16) for wd, ino in watches}
        if root.stat().st_ino in by_inode:
            return {p: by_inode.get((root / p).stat().st_ino) for p in paths}
    raise RuntimeError('workspace watch missing')


def check_timeout(log, code):
    assert code == 101 and 'timed out waiting for ready configuration watch' in log
    drains = re.findall(r'drain ConfigWatchBatch .*?changed_paths: \["([^"]+)"\], resync_required: false, coverage_lost: false', log)
    assert drains == ['AGENTS.md', 'AGENTS.md', SKILLS] and log.count('drain ') == 3
    assert 'callback ' not in log.rsplit('drain ', 1)[1]
    return drains


def natural(work):
    results = []
    for _ in range(100):
        with subprocess.Popen(COMMAND, cwd=work, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) as proc:
            try:
                log, _ = proc.communicate(timeout=0.5)
            except subprocess.TimeoutExpired:
                watches = snapshot(proc.pid, work)
                log, _ = proc.communicate(timeout=10)
                drains = check_timeout(log, proc.returncode)
                assert watches == {'.': 1, '.agents': 3, SKILLS: None, SKILLS + '.old': None, CHILD: None}
                return dict(before_timeout=results, drains=drains, skill_written=True, wd=watches)
            if proc.returncode == 0 and '1 passed' in log:
                results.append('pass')
            elif proc.returncode == 101 and 'expected change under replacement' in log:
                results.append('assertion')
            else:
                raise RuntimeError('unexpected native result')
    return dict(before_timeout=results, timeout_observed=False)


def events(lines):
    # Emit only fixed labels for completed calls, including split strace records.
    pending = {}
    for line in lines:
        tid, call = line.split(None, 1)
        if call.endswith(' <unfinished ...>'):
            pending[tid] = call.removesuffix(' <unfinished ...>')
            continue
        if call.startswith('<... '):
            call = pending.pop(tid) + call.split('resumed>', 1)[1]
        if call.startswith('statx(') and '/.agents/skills"' in call and '= -1 ENOENT' in call:
            yield 'skills missing'
        if not re.search(r' = \d+(?: \(DELAYED\))?$', call):
            continue
        if call.startswith('inotify_add_watch('):
            for path in ['.agents', SKILLS, CHILD]:
                if f'/{path}"' in call:
                    yield 'watch ' + path
        elif call.startswith('rename('):
            if '/skills.old"' in call:
                yield 'move out'
            if '/skills.new"' in call:
                yield 'move in'
        elif call.startswith('mkdir(') and '/new-skill"' in call:
            yield 'mkdir new-skill'
        elif call.startswith('write('):
            if '"drain "' in call:
                yield 'drain'
            if '/new-skill/SKILL.md>' in call and '= 7' in call:
                yield 'write SKILL.md'


def scheduled(work, delay):
    trace = work / 'syscalls'
    args = ['strace', '-f', '-y', '-s', '512', '-o', trace,
            '-e', 'trace=rename,statx,inotify_add_watch,mkdir,write',
            '-e', 'inject=rename:delay_exit=20ms:when=1..4']
    if delay:
        args += ['-e', 'inject=inotify_add_watch:delay_enter=80ms:when=3']
    run = subprocess.run(args + COMMAND, cwd=work, text=True, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT, timeout=15)
    sequence = list(events(trace.read_text().splitlines()))
    parent = 'watch .agents'
    root = 'watch ' + SKILLS
    # strace can print the delayed move-out return after the failed lookup.
    assert sequence[:3] == [root, 'drain', 'drain']
    assert set(sequence[3:5]) == {'move out', 'skills missing'}
    assert sequence.index('mkdir new-skill') < sequence.index('write SKILL.md')
    if delay:
        drains = check_timeout(run.stdout, run.returncode)
        assert sequence[5:] == ['move in', parent, 'drain', 'mkdir new-skill', 'write SKILL.md']
        return dict(events=sequence, drains=drains, timeout_wait=4)
    assert run.returncode == 0 and '1 passed' in run.stdout
    assert sequence.index(parent) < sequence.index('move in') < sequence.index(root, 1) < sequence.index('mkdir new-skill')
    assert 'drain ConfigWatchBatch { changed_paths: [".agents/skills/new-skill"' in run.stdout
    return dict(events=sequence, child_delivered=True)


with tempfile.TemporaryDirectory() as directory:
    work = Path(directory).resolve()
    os.environ['TMPDIR'] = str(work)
    print(json.dumps(dict(binary_sha256=hashlib.sha256(BINARY.read_bytes()).hexdigest(),
                          natural=natural(work), control=scheduled(work, False),
                          delayed=scheduled(work, True)), indent=2))
