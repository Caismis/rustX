"""Measure independent Linux jobs once per matched block, with untouched suite revisions."""
import argparse
import json
import os
from pathlib import Path
import random
import re
import subprocess
import tempfile

from measure import BASE, COMBINED, CURRENT, digest, measure, save

NEW = ['GoalLifecycle', 'ExecutionTransport']
PROPERTY = 'intersection_takes_each_tighter_limit'
FEED = 'delivers ordered changes and retirement'
TRACES = {COMBINED: 8, CURRENT: 10}


def checks(group, text, root, revision=COMBINED):
    if group == 'stage':
        return re.findall(r'prepared \d+ package binaries beside \d+ test harness', text)
    if group == 'proof':
        counts = re.findall(r'verification results:: (\d+) verified, 0 errors', text)
        assert '11' in counts and '6' in counts
        return ['rustx-types/11', 'rustx/6']
    if group == 'capture':
        return re.findall(r'^Captured (\w+ [\w:]+) \d+$', text, re.M)
    if group == 'trace':
        ids = re.findall(r'^(\w+ [\w:]+): matched \d+, negative control rejected at \d+', text, re.M)
        assert len(ids) == TRACES[revision]
        return ids
    if group in ('earlier', 'pairs'):
        names = re.findall(r"^'([\w.]+)' (?:depends on axioms|does not depend on any axioms)", text, re.M)
        models = re.findall(r'^([A-Z][A-Za-z]+)$', text, re.M)
        assert names and (set(models) == set(NEW) if group == 'pairs' else not set(models) & set(NEW))
        return models + names + re.findall(r'^Rejected (lean:\w+|\w+)', text, re.M)
    if group == 'fleet':
        return re.findall(r'^([a-z]+): (?:Model checking completed|Error:)', text, re.M)
    if group.startswith('web'):
        doc = json.loads((root / 'web-console/study-report.json').read_text())
        return [case['fullName'] for suite in doc['testResults'] for case in suite['assertionResults']
                if case['status'] == 'passed']
    return re.findall(r'^test (\S+) \.\.\. ok$', text, re.M)


def commands(lane, combined, revision=COMBINED):
    cargo = ['cargo', 'test', '--locked', '--lib', '-p']
    if lane == 'models':
        if combined:
            # The current runner loads each model before verifying it.
            run = 'v.verify(n)' if revision == COMBINED else 'v.verify(n,*v.load_model(n))'
            yield 'earlier', ['python3', '-c', 'import sys,runpy;sys.path.insert(0,"test-support");'
                'import verify_lifecycles as v;v.check_versions();'
                'import os,subprocess;'
                '[subprocess.run([sys.executable,v.SKILLS/p],check=True) for p in ("verify-request-input/verify.py","verify-rustx-durable/model/check_models.py")];'
                f'[{run} for n in v.MODELS if n not in v.PACKAGES]'], 900
        else:
            yield 'earlier', ['python3', 'test-support/verify_lifecycles.py', '--formal-only'], 900
        if combined:
            yield 'pairs', ['python3', 'test-support/verify_lifecycles.py', '--formal-only', *NEW], 900
            yield 'fleet', ['bash', 'docs/fleet/verification/check.sh'], 900
    elif lane == 'proof':
        yield 'proof', ['bash', 'test-support/verify_verus.sh'], 1800
    elif lane == 'loom':
        yield 'loom', ['python3', 'test-support/verify_loom.py'], 3600
    elif lane in ('trace', 'capture'):
        if lane == 'trace':
            yield 'trace', ['python3', 'test-support/verify_traces.py'], 3600
        else:
            yield 'capture', ['python3', '-c', 'import sys;sys.path.insert(0,"test-support");'
                'import verify_traces as v;'
                'v.compare=lambda model,test,events:print("Captured",model,test,len(events));v.main()'], 3600
        yield 'witness' if lane == 'trace' else 'capture-witness', ['python3', '-c', 'import sys;sys.path.insert(0,"test-support");import verify_lifecycles as v;v.rust_tests(list(v.PACKAGES))'], 1200
    elif lane == 'rust':
        types = [*cargo, 'rustx-types', '--all-features', '--', 'model::images::', 'model::adapter::response_budget::tests::']
        yield 'types', types, 1200
        if combined:
            yield 'types-fixed', [*types, '--skip', PROPERTY], 1200
        yield 'stage', ['python3', 'test-support/prepare_native_tests.py', '--',
                        *cargo, 'rustx-process-supervisor', '--no-run'], 1200
        yield 'native', [*cargo, 'rustx-process-supervisor', '--', 'signal', 'cancellation', '--test-threads=1'], 1200
    elif lane == 'web':
        args = ['node', 'node_modules/vitest/vitest.mjs', 'run', '--reporter=json',
                '--outputFile=study-report.json', 'test/file-observation.test.ts']
        if combined:
            args.append('test/file-observation-feed.test.ts')
        yield 'web', args, 1200
        if combined:
            yield 'web-fixed', [*args, '-t', f'^(?!.*{FEED})'], 1200


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('lane', choices=['models', 'proof', 'loom', 'trace', 'capture', 'rust', 'web'])
    parser.add_argument('original', type=Path)
    parser.add_argument('combined', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--revision', choices=[COMBINED, CURRENT], default=COMBINED,
                        help='suite revision checked out in the combined tree')
    args = parser.parse_args()
    if args.revision == CURRENT and args.lane == 'proof':
        parser.error('Verus runs outside FULL at the current revision')
    out = args.output.resolve() / args.lane
    out.mkdir(parents=True, exist_ok=True)
    rng = random.Random(757)
    incomplete = []
    for n in (1, 2):
        suites = [(args.revision, args.combined.resolve())]
        if args.lane in ('web', 'models', 'rust'):
            suites.append((BASE, args.original.resolve()))
        rng.shuffle(suites)
        for revision, root in suites:
            assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip() == revision
            combined = revision != BASE
            for profile in (['fast', 'full'] if args.lane == 'web' else ['full']):
                env = dict(CARGO_TARGET_DIR=str(out / f'build-{revision[:9]}-{n}'),
                           RUSTX_FC_SCALE='1' if profile == 'fast' else '2',
                           PROPTEST_RNG_SEED='757', PROPTEST_CASES='512', RUSTX_FC_SEED='757')
                for cache in ('cold', 'warm'):
                    for group, cmd, limit in commands(args.lane, combined, revision):
                        current = dict(env)
                        if group == 'types-fixed':
                            current['CARGO_TARGET_DIR'] = str(out / f'omit-{revision[:9]}-{n}')
                        name = f'{profile}-{revision[:9]}-{n}-{cache}-{group}'
                        dest = out / f'{name}.json'
                        if dest.exists():
                            if json.loads(dest.read_text())['exit']:
                                incomplete.append(name)
                            continue
                        work = root / 'web-console' if args.lane == 'web' else root
                        if args.lane == 'web':
                            (work / 'study-report.json').unlink(missing_ok=True)
                            cache_path = out / f'vite-{profile}-{revision[:9]}-{n}-{group}'
                            if cache == 'cold':
                                cache_path.mkdir()
                            else:
                                assert any(cache_path.iterdir()), cache_path
                            with tempfile.NamedTemporaryFile(mode='w', dir=work, suffix='.config.ts') as config:
                                config.write("import config from './vite.config';\n"
                                             "export default {...config, cacheDir: process.env.STUDY_CACHE};\n")
                                config.flush()
                                row, text = measure(work, out, name, [*cmd, '--config', config.name],
                                                    limit=limit, STUDY_CACHE=str(cache_path), **current)
                                row['command'][-1] = '$STUDY_CONFIG'
                                row['cacheDirectory'] = cache_path.name
                        else:
                            row, text = measure(work, out, name, cmd, limit=limit, **current)
                        ids = [] if row['exit'] else checks(group, text, root, revision)
                        if row['exit'] or not ids:
                            incomplete.append(name)
                        row.update(group=group, revision=revision, profile=profile, repetition=n,
                                   cache=cache, checks=ids, lock=digest(work / ('pnpm-lock.yaml' if group.startswith('web') else 'Cargo.lock')))
                        save(dest, row)
    if incomplete:
        raise SystemExit(f'Incomplete commands: {incomplete}')


if __name__ == '__main__':
    main()
