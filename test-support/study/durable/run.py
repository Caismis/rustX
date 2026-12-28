"""Run from the repository root with Python 3 on Linux."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
WORK = Path(os.environ.get('DURABLE_WORK', Path.home() / '.cache/rustx/durable-study')).resolve()
os.environ.update(CARGO_BUILD_JOBS='3', CARGO_PROFILE_TEST_DEBUG='0',
                  CARGO_TARGET_DIR=str(WORK / 'target'))
if 'TLC_JAR' in os.environ:
    os.environ['TLC_JAR'] = str(Path(os.environ['TLC_JAR']).expanduser().resolve())
FIX = {366: 'a775e7094', 671: '9b451f772', 672: '49e3e481b'}
BASE, MAIN, FULL = 'c23cfb615', '32626e8ef', 'da5a43e83'
DEATH = 'tests/boundary/durable/process_death/'
HISTORY = 'tests/scripted/app_server/protocol/history.rs'
PLUGINS = 'tests/scripted/app_server/configuration/plugins.rs'


def sha(data):
    return hashlib.sha256(data).hexdigest()


def git(*args):
    return subprocess.check_output(['git', *args])


def command(root, name, args, **env):
    log = WORK / (name + '.log')
    rss = WORK / (name + '.rss')
    start = time.time_ns()
    with log.open('wb') as out:
        rc = subprocess.call(['/usr/bin/time', '-f', '%M', '-o', rss, 'timeout', '-k', '5', '1200', *args],
                             cwd=root, stdout=out, stderr=subprocess.STDOUT, env={**os.environ, **env})
    row = dict(name=name, argv=list(map(str, args)), env=env, root=root.name, start=start,
               ms=(time.time_ns()-start)//1000000, rss_kib=int(rss.read_text().splitlines()[-1]),
               rc=rc, log=sha(log.read_bytes()))
    (WORK / (name + '.json')).write_text(json.dumps(row))
    print(name, rc, row['ms'], flush=True)
    return log.read_text(errors='replace'), rc


def inject(root, case):
    def append(path, text):
        with (root / path).open('a') as out:
            out.write('\n' + text)
    if case == 366:
        child = root / DEATH / 'child.rs'
        key = '        GOAL_ROUND => {'
        assert child.read_text().count(key) == 1
        child.write_text(child.read_text().replace(key, (HERE / 'child.rs').read_text() + key))
        goal = (HERE / 'goal.rs').read_text()
        if not root.name.startswith('h'):
            goal = goal.replace('        super::harness::write_runtime_config_with_goal(lab.root());\n', '')
        append(DEATH + 'conformance.rs', goal)
    elif case == 671:
        src = (root / HISTORY).read_text()
        setup = src[src.index('#[tokio::test'):src.index('        let mut content = Vec::new();')]
        append(HISTORY, re.sub('async fn t08_\\w+', 'async fn witness671', setup) + (HERE / 'content.rs').read_text())
    else:
        append(PLUGINS, (HERE / 'plugin.rs').read_text())


def archive(rev, name):
    root = WORK / name
    root.mkdir(parents=True, exist_ok=True)
    subprocess.run(['tar', '-xm', '-C', root], input=git('archive', rev), check=True)
    return root


def toolchain(root):
    return {'RUSTUP_TOOLCHAIN': '1.98.1' if root.name.startswith('h366-') else '1.100.0'}


def build(root, name, package='rustx'):
    flags = ['--features', 'rustx-process-supervisor/test-support'] if package == 'rustx-types' else []
    text, rc = command(root, name, ['cargo', 'test', '--locked', '-p', package, '--lib', '--no-run', *flags],
                       **toolchain(root))
    if rc:
        raise RuntimeError(f'build failed, see {WORK / (name + ".log")}')
    exe, = re.findall(r'Executable unittests .* \((.*)\)', text)
    destination = WORK/'december' if name.startswith(('h671-', 'h672-')) else WORK
    return Path(shutil.copy2(root / exe, destination / (name + '.bin')))


def historical():
    os.environ['CARGO_TARGET_DIR'] = str(WORK / 'historical')
    for case, fix in FIX.items():
        for rev in [fix+'^', fix]:
            if case == 672 and rev == fix:
                continue  # Same tree as the #671 parent.
            name = f'h{case}-{rev}'
            if sys.argv[2:] and name not in sys.argv[2:]:
                continue
            root = archive(rev, name)
            cases = [671,672] if case == 671 and rev.endswith('^') else [case]
            for selected in cases:
                inject(root, selected)
            binary = build(root, name)
            for selected in cases:
                key = name if selected == case else 'h672-'+FIX[672]
                command(root, 'qual-'+key, [binary, f'witness{selected}', '--nocapture'])
    if not sys.argv[2:]:
        # The historical creation cache can refresh before the next Session opens.
        for rep in range(2, 11):
            for name, side in [('h672-49e3e481b^', 'parent'), ('h671-9b451f772^', 'fix')]:
                binary = WORK / 'december' / (name + '.bin')
                command(WORK/name, f'repeat{rep}-672-{side}', [binary, 'witness672', '--nocapture'])


if __name__ == '__main__' and sys.argv[1] == 'historical':
    historical()
