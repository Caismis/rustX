"""Run with python3 run.py WORKDIR. Use an empty work directory for a fresh replay."""
import difflib
import hashlib
import itertools
import json
import os
from pathlib import Path
import platform
import random
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
WORK = Path(sys.argv[1] if len(sys.argv) > 1 else '.').resolve()
BASE, ALL = 'c23cfb615', 'da5a43e83'
RUST = 'src/local_runtime/session_runtime_manager/execution.rs'
PIPE = 'web-console/src/client/request-pipeline.ts'
FEED = 'web-console/src/workspaces/file-observation.ts'
REQUEST = 'test/request-lifetime.test.ts'
PROPERTY = 'test/file-observation-feed.test.ts'
INSTALL = ['pnpm', 'install', '--frozen-lockfile', '--ignore-scripts']
ENV = dict(NO_COLOR='1', RUSTX_FC_SEED='757', RUSTX_FC_SCALE='1',
           CARGO_PROFILE_TEST_DEBUG='0', CARGO_TARGET_DIR=str(WORK / 'target'))


def git(*args):
    return sp.check_output(['git', *args], cwd=ROOT, text=True).strip()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def save(name, value):
    (HERE / name).write_text(json.dumps(value, ensure_ascii=False, indent=1) + '\n')


def run(folder, cmd):
    start = time.monotonic()
    with tempfile.NamedTemporaryFile() as usage:
        result = sp.run(['/usr/bin/time', '-q', '-o', usage.name, '-f', '%M',
                         'timeout', '-k', '10', '1200', *cmd], cwd=folder,
                        env=os.environ | ENV, stdout=sp.PIPE, stderr=sp.STDOUT)
        return dict(command=cmd, seconds=round(time.monotonic() - start, 4),
                    peakKiB=int(usage.read()), exit=result.returncode,
                    log=result.stdout.decode(errors='replace').replace(str(WORK), '$WORK'))


def setup(folder, cmd):
    row = run(folder, cmd)
    if row['exit']:
        raise RuntimeError(row['log'][-3500:])
    return row


def archive(rev, dest, *paths):
    dest.mkdir()
    with tempfile.TemporaryFile() as tar:
        sp.run(['git', 'archive', rev, *paths], cwd=ROOT, stdout=tar, check=True)
        tar.seek(0)
        sp.run(['tar', '-xmf', '-'], cwd=dest, stdin=tar, check=True)


def between(text, start, stop):
    i = text.index(start)
    return text[i:text.index(stop, i)]


def patch(folder, family):
    path = {'658': PIPE, '718': RUST, 'synthetic': FEED}[family]
    file = folder / path
    clean = file.read_text()
    if family == '658':
        old = "      if (pending.request.method === 'session/detach' && !this.controlAvailable(pending.request.method)) continue;\n"
        new = ''
    elif family == '718':
        old = between(clean, '                    if Instant::now() >= deadline {\n                        return Err(execution_wait_timeout());\n                    }\n                    connection.resume_context', '                }\n                dispatch(connection)')
        new = '                    return Err(io::Error::new(io::ErrorKind::NotConnected,\n                        "Session execution unavailable: execution context is closed"));\n'
    else:
        old, new = 'decoder.decode(chunk.value, { stream: true })', 'decoder.decode(chunk.value)'
    assert clean.count(old) == 1
    faulty = clean.replace(old, new)
    file.write_text(faulty)
    delta = ''.join(difflib.unified_diff(clean.splitlines(True), faulty.splitlines(True), 'a/'+path, 'b/'+path))
    (HERE / (family + '.patch')).write_text(delta)
    return digest(delta.encode())


COMMON = ['a_refused_page_admission_writes_no_frame_and_keeps_the_connection',
          'the_endpoint_dispatches_one_bounded_read_for_its_own_session']
OLD = 'an_expired_page_deadline_times_out_and_retires_the_connection'
FIX = ['expired_page_retires_the_pair_and_next_read_resumes_the_same_context',
       'context_resume_shares_the_read_deadline', 'context_resume_rechecks_cancellation_after_acknowledgement',
       'metadata_page_uses_only_the_time_remaining_after_resume']


def adapt_rust(rev, text):
    if rev == '765c11f76':
        start = '    fn scripted_context('
        end = '    async fn pending_skill_release_waits_behind_a_healthy_data_owner'
        helpers = between(git('show', '5f22d6118:' + RUST), start, end)
        text = text.replace(between(text, start, end), helpers)
    if rev == BASE:
        reviewed = git('show', ALL+':'+RUST)
        original = git('show', BASE+':'+RUST)
        for selector in COMMON + FIX:
            start = 'fn ' + selector + '()'
            assert between(original, start, '\n    }') == between(reviewed, start, '\n    }')
        previous = between(git('show', '765c11f76:'+RUST), '    fn '+OLD, '    fn detached_cancellation')
        text = text.replace('    fn detached_cancellation', '    #[test]\n'+previous+'    fn detached_cancellation')
    return text.replace('    fn detached_cancellation', (HERE / 'resume.rs').read_text()+'\n    fn detached_cancellation')


def rust_build(rev, fault):
    name = rev + ('-fault' if fault else '-clean')
    folder = WORK / name
    archive(rev, folder)
    file = folder / RUST
    row = dict(rev=git('rev-parse', rev), lock=digest((folder / 'Cargo.lock').read_bytes()))
    if fault:
        row['patch'] = patch(folder, '718')
    row['source'] = digest(file.read_bytes())
    file.write_text(adapt_rust(rev, file.read_text()))
    row['adapted'] = digest(file.read_bytes())
    sys.path.insert(0, str(HERE.parent / 'runtime'))
    import focus
    focus.KEEP.add(RUST)
    focus.focus(folder)
    row['focus'] = digest((WORK / (name+'.focus')).read_bytes())
    build = setup(folder, ['cargo', 'test', '--locked', '-j2', '-p', 'rustx', '--lib', '--no-run'])
    log = build.pop('log')
    binary = Path(re.search(r'Executable unittests .*? \((.+)\)', log)[1].replace('$WORK', str(WORK)))
    shutil.copy2(folder / binary, WORK / (name+'.bin'))
    row['binary'] = digest((WORK / (name+'.bin')).read_bytes())
    row['build'] = build
    return row


def rust_run(name, selectors):
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        folder = Path(tmp)
        shutil.copy2(WORK / (name+'.bin'), folder / 'unit')
        row = run(folder, ['./unit', '--test-threads=1', *['execution::tests::'+s for s in selectors]])
        row['tests'] = dict(re.findall(r'^test (\S+) \.\.\. (ok|FAILED|ignored)', row['log'], re.M))
        return row


def rust_prepare():
    data = {}
    for rev, fault in [('765c11f76', False), ('5f22d6118', False), (BASE, False), (BASE, True)]:
        name = rev + ('-fault' if fault else '-clean')
        print(name, flush=True)
        data[name] = rust_build(rev, fault)
        data[name]['qualification'] = [rust_run(name, ['witness_718']) for _ in range(2)]
        save('rust-setup.json', data)


def web_build(rev):
    folder = WORK / rev
    archive(BASE if rev == ALL else rev, folder, 'web-console', 'protocol', 'tui')
    if rev == ALL:
        for path in ['web-console/package.json', 'web-console/pnpm-lock.yaml',
                     'web-console/'+PROPERTY, 'protocol/app-server/test-support/property-runs.ts']:
            target = folder / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(sp.check_output(['git', 'show', ALL+':'+path], cwd=ROOT))
        request = folder / 'web-console' / REQUEST
        reviewed = sp.check_output(['git', 'show', ALL+':web-console/'+REQUEST], cwd=ROOT)
        assert reviewed.replace(b'app-server/v106', b'app-server/v104') == request.read_bytes()
    web = folder / 'web-console'
    steps = []
    locks = {}
    for project in [web, folder / 'tui', folder / 'protocol/app-server']:
        locks[str(project.relative_to(folder))] = digest((project / 'pnpm-lock.yaml').read_bytes())
        steps.append(setup(project, INSTALL))
    node = Path(shutil.which('node')).resolve().parents[1]
    for target in ['node_modules/node-pty', 'host/workspace-fs']:
        steps.append(setup(web, ['node', str(node / 'lib/node_modules/npm/node_modules/node-gyp/bin/node-gyp.js'),
                                 'rebuild', '--directory', target, '--nodedir='+str(node)]))
    for step in steps:
        step['log'] = step['log'].splitlines()[-1]
    return dict(rev=git('rev-parse', rev), production=git('rev-parse', BASE if rev == ALL else rev), locks=locks, steps=steps,
                vitest=json.loads((web/'node_modules/vitest/package.json').read_text())['version'])


def feed_test(text, arm):
    if arm == 'omit':
        return text.replace(between(text, "it('delivers ordered changes", "it('loses a limit-sized"), '')
    return "import {appendFileSync} from 'node:fs';\n" + text.replace('      const frames =',
        "      appendFileSync('draws', JSON.stringify([changes,complete,splits])+'\\n');\n      const frames =")


def web_run(rev, faulty, family, mode, arm):
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        start = time.monotonic()
        folder = Path(tmp)
        web = folder / 'web-console'
        # Independent sources, hard-linked installed packages, private cache directories.
        for project in ['web-console', 'tui', 'protocol/app-server']:
            source = WORK / rev / project
            dest = folder / project
            shutil.copytree(source, dest, symlinks=True, ignore=shutil.ignore_patterns('node_modules'))
            sp.run(['cp', '-al', source / 'node_modules', dest], check=True)
        for file in (WORK / rev / 'protocol').iterdir():
            if file.name != 'app-server':
                dest = folder / 'protocol' / file.name
                if file.is_dir():
                    shutil.copytree(file, dest, symlinks=True)
                else:
                    shutil.copy2(file, dest)
        meta = {}
        if faulty:
            meta['patch'] = patch(folder, family)
        if mode == 'reproducer':
            files = ['test/counterexample.test.ts']
            original = (web / PROPERTY).read_text()
            helpers = original[:original.index("it('delivers")]
            body = between(original, '      const frames =', '    }), propertyRuns());')
            (web / files[0]).write_text(helpers + "it('replay split ID', async () => {\n"
                + "  const changes = Array(3).fill(ids[0]), complete = false, splits = [648164611];\n"
                + body + '});\n')
        elif mode == 'witness':
            files = ['test/witness.test.ts']
            witness = 'retry.ts' if family == '658' else 'partition.ts'
            shutil.copy2(HERE / witness, web / files[0])
        else:
            files = [REQUEST]
            if mode == 'discovery' and family == '658':
                file = web / REQUEST
                text = file.read_text()
                file.write_text(text.replace(between(text, "it('keeps initialization retry", "it('T20 six ordinary"), ''))
            if rev == ALL:
                files.append(PROPERTY)
                file = web / PROPERTY
                text = feed_test(file.read_text(), arm)
                file.write_text(text)
                meta['fixed'] = digest(text[text.index("it('loses a limit-sized"):].encode())
        meta['hashes'] = {str(p.relative_to(folder)): digest(p.read_bytes()) for p in
                          [folder / PIPE, folder / FEED, *(web / f for f in files)] if p.exists()}
        meta['prepareSeconds'] = round(time.monotonic()-start, 4)
        row = run(web, ['node', 'node_modules/vitest/vitest.mjs', 'run', *files, '--maxWorkers=1',
                        '--no-cache', '--reporter=json', '--outputFile=report.json'])
        if (web / 'report.json').exists():
            report = json.loads((web / 'report.json').read_text())
            tests = {}
            for suite in report['testResults']:
                if suite['message']:
                    row['log'] += suite['message']
                for case in suite['assertionResults']:
                    key = Path(suite['name']).name + ' ' + case['fullName']
                    assert key not in tests
                    tests[key] = case['status']
                    row['log'] += '\n'.join(case['failureMessages'])
            row['tests'] = tests
            row['total'] = report['numTotalTests']
        row['log'] = row['log'].replace(str(folder), '$CELL').replace('$WORK/'+folder.name, '$CELL')
        if (web / 'draws').exists():
            draws = (web / 'draws').read_bytes()
            meta['inputs'] = digest(draws)
            meta['draws'] = len(draws.splitlines())
            (HERE / (meta['inputs']+'.jsonl')).write_bytes(draws)
        return row | meta


def web_prepare():
    data = {}
    for rev in ['8e07ae251', '8092a9e80', BASE, ALL]:
        print(rev, flush=True)
        data[rev] = web_build(rev)
        data[rev]['qualification'] = []
        for faulty in ([False, True] if rev == BASE else [False]):
            for _ in range(2):
                row = web_run(rev, faulty, '658', 'witness', 'external')
                print(row['exit'], row['log'][:240], flush=True)
                data[rev]['qualification'].append(row)
                save('web-setup.json', data)


def schedule(kind):
    rng = random.Random(757)
    families = ['718'] if kind == 'rust' else ['658', 'synthetic']
    arms = ['baseline', 'combined'] + ([] if kind == 'rust' else ['omit'])
    for rep in (1, 2):
        cells = list(itertools.product(families, ['retention', 'discovery'], arms, [False, True]))
        rng.shuffle(cells)
        for family, mode, arm, fault in cells:
            yield dict(rep=rep, family=family, mode=mode, arm=arm, fault=fault)


def score(kind):
    rows, inventories = [], {}
    for cell in schedule(kind):
        print(cell, flush=True)
        arm, mode, fault = cell['arm'], cell['mode'], cell['fault']
        if kind == 'rust':
            name = BASE + ('-fault' if fault else '-clean')
            row = rust_run(name, COMMON + (FIX if mode == 'retention' else [OLD]))
            row['build'] = name
        else:
            rev = BASE if arm == 'baseline' else ALL
            row = web_run(rev, fault, cell['family'], mode, arm)
        tests = row.pop('tests', {})
        ids = sorted(tests)
        key = digest(json.dumps(ids).encode())[:16]
        inventories[key] = ids
        row['inventory'] = key
        row['exceptions'] = {k:v for k,v in tests.items() if v not in ('ok','passed')}
        print(row['exit'], len(ids), list(row['exceptions']), flush=True)
        rows.append(cell | row)
        save(kind+'.json', dict(inventories=inventories, runs=rows))


def positive_witness():
    save('reproducer.json', [web_run(ALL, fault, 'synthetic', 'reproducer', 'external')
                             for fault in (False, True)])
    save('partition.json', [web_run(BASE, fault, 'synthetic', 'witness', 'external')
                            for _ in range(2) for fault in (False, True)])


def environment():
    refs = [BASE, ALL, '8e07ae251', '8092a9e80', '765c11f76', '5f22d6118']
    main = git('rev-list', '--first-parent', BASE).splitlines()
    for rev, parent in [('8092a9e80', '8e07ae251'), ('5f22d6118', '765c11f76')]:
        assert main[main.index(git('rev-parse', rev))+1] == git('rev-parse', rev+'^') == git('rev-parse', parent)
    return dict(platform=platform.platform(), python=sys.version, seed=757, timeout=1200,
                tools={tool:sp.check_output([tool, '--version'], text=True, cwd=ROOT).strip()
                       for tool in ('node','pnpm','cargo','rustc','git')},
                commits={rev:git('rev-parse', rev) for rev in refs},
                commonProduction=git('rev-parse', BASE+'^{tree}'),
                reviewedBlobs={path:git('rev-parse', ALL+':'+path) for path in (
                    RUST, 'web-console/'+REQUEST, 'web-console/'+PROPERTY,
                    'protocol/app-server/test-support/property-runs.ts', 'web-console/package.json',
                    'web-console/pnpm-lock.yaml')},
                fastCheck=json.loads(git('show', ALL+':web-console/package.json'))['devDependencies']['fast-check'],
                sources={p.name:digest(p.read_bytes()) for p in HERE.iterdir()
                         if p.suffix in ('.ts','.rs','.py','.patch') or p.name == 'plan.md'},
                focus=digest((HERE.parent / 'runtime/focus.py').read_bytes()),
                environment=ENV | {'CARGO_TARGET_DIR':'$WORK/target'})


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit('Usage: python3 run.py EMPTY_WORKDIR')
    WORK.mkdir(parents=True, exist_ok=True)
    web_prepare()
    positive_witness()
    rust_prepare()
    score('web')
    score('rust')
    save('environment.json', environment())
    sp.run([sys.executable, HERE / 'audit.py'], check=True)
