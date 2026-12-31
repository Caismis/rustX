"""Score qualified pairs only. Run after run.py history and ports.py."""
import json
import platform
import random
import re
import subprocess as sp
import sys

from run import BASE, HEAD, HERE, OUT, ENV, FIX, RACE, command, git, save, sha

MODES = ['retention', 'discovery']
ARMS = ['baseline', 'combined']
SIDES = ['clean', 'fault']
SIGNATURE = {'690':'retirement violation', '682':'rollback violation', '158':'journal provenance violation'}
ADDED = 'only_the_latest_reconnected_schema_can_authorize_dispatch'
CANCEL = ['parent_cancellation_during_retry_backoff_cancels_the_child',
          'parent_runtime_drain_during_child_retry_backoff_reaches_quiescence',
          'cancellation_after_terminalization_cannot_rewrite_the_result', RACE,
          'cancel_before_attempt_admission_arms_the_one_shot_intent',
          'cancel_after_admission_before_request_start_wins_the_m9_frontier',
          'cancel_after_request_start_cancels_the_in_flight_request']


def binary(pr, mode, side):
    if pr == '682':
        return f'682-{mode}-{side}'
    prior = '-prior' if pr == '158' and mode == 'discovery' else ''
    return 'common-' + ('clean' if side == 'clean' else pr) + prior


def select(key, pr, mode, arm):
    listing = (OUT/f'{key}-list.log').read_text()
    ids = []
    for name in re.findall(r'^(.+): test$', listing, re.M):
        leaf = name.split('::')[-1]
        if 'witness_' in name:
            continue
        if pr == '690' and 'mcp::connection::catalog_tests::' in name:
            if mode == 'discovery' and leaf.startswith(('failed_retirement_', 'cancelled_reconnect_')):
                continue
            if arm == 'baseline' and leaf == ADDED:
                continue
        elif pr == '682' and 'watch::config::tests::' in name:
            pass
        elif pr == '158' and leaf in CANCEL and ('subagent::conformance::' in name or 'subagent_child::tests::' in name):
            pass
        else:
            continue
        ids.append(name)
    expected = {'690':23 + (arm=='combined') - 2*(mode=='discovery'),
                '682':16 if mode=='retention' else 10, '158':len(CANCEL)}[pr]
    if len(ids) != expected:
        raise ValueError(f'{key} expected {expected}, found {ids}')
    return sorted(ids)


def qualified(pr, data):
    for key, row in data.items():
        faulty = key.endswith('^') or key.endswith('-fault') or key in ['common-'+pr, 'common-'+pr+'-prior']
        witness = row.get('w'+pr, {})
        output = witness.get('output', '')
        if not ('running 1 test\n' in output and 'witness_'+pr in output):
            return False
        if faulty:
            if witness['exit'] != 101 or SIGNATURE[pr] not in output:
                return False
        elif witness['exit'] or '1 passed' not in output:
            return False
    return True


def evaluate(text, status, ids):
    actual = dict(re.findall(r'^test (\S+) \.\.\. (ok|FAILED|ignored)', text, re.M))
    if status == 124:
        return 'timeout', actual
    if sorted(actual) != ids or 'ignored' in actual.values() or 'test result:' not in text:
        return 'incomplete', actual
    if status == 0 and all(v == 'ok' for v in actual.values()):
        return 'pass', actual
    signatures = {'failed_retirement_blocks_replacement_and_survives_drain':'left: 2\n right: 1',
                  'partial_initial_recursive_registration_rolls_back_to_baseline_on_cancel':'active_watches.lock().unwrap().is_empty()',
                  'partial_recursive_rollback_preserves_other_subscribers_descendant_watch':'edited during rollback gap',
                  CANCEL[1]:"the child's durable cancellation provenance is RuntimeShutdown",
                  RACE:'the child journal records the same first-winner reason as the parent'}
    for name, result in actual.items():
        if result == 'FAILED':
            signature = signatures.get(name.split('::')[-1])
            diagnostic = text.partition(f'---- {name} stdout ----')[2].split('---- ')[0]
            if not signature or signature not in diagnostic:
                return 'unexpected', actual
    return ('matching' if status == 101 and 'FAILED' in actual.values() else 'unexpected'), actual


def classify(runs, mode):
    flags = []
    for arm in ARMS:
        rows = [r for r in runs if r['arm'] == arm and r['mode'] == mode]
        clean = [r['verdict'] for r in rows if r['side'] == 'clean']
        a, b = [r for r in rows if r['side'] == 'fault']
        if clean != ['pass', 'pass'] or a['verdict'] != b['verdict'] or a['failed'] != b['failed']:
            return 'unscorable'
        flags.append({'pass': False, 'matching': True}.get(a['verdict']))
    return {(True, True): 'A', (True, False): 'B', (False, True): 'C', (False, False): 'D'}.get(tuple(flags), 'unscorable')


def score(pr):
    fix = FIX[pr]
    keys = ['history-'+fix+'^', 'history-'+fix]
    if pr == '158':
        keys.append('history-5ccc1bf24')
    keys += sorted({binary(pr, mode, side) for mode in MODES for side in SIDES})
    builds = {key:json.loads((OUT/(key+'.json')).read_text()) for key in keys}
    for key, row in builds.items():
        if 'binary' in row:
            assert sha(OUT/key) == row['binary'] and sha(OUT/(key+'-list.log')) == row['list_sha256']
    main = git('rev-parse', 'fe465d2e6')
    merge = git('rev-parse', '5ccc1bf24' if pr == '158' else fix)
    assert merge in git('rev-list', '--first-parent', main).splitlines()
    assert git('rev-parse', merge+'^') == git('rev-parse', fix+'^')
    focused = [OUT/(ref+'.focus') for ref in [fix+'^', fix, BASE] + (['5ccc1bf24'] if pr == '158' else [])]
    data = dict(pr=pr, builds=builds, seed=757, timeout_s=1200, original=git('rev-parse', BASE),
                first_parent_of=main, merge=merge, parent=git('rev-parse', fix+'^'), fix=git('rev-parse', fix),
                focus={f.name:sha(f) for f in focused if f.exists() and pr!='682'},
                jobs=int(ENV['CARGO_BUILD_JOBS']), profile_test_debug=0, cache='shared target, compiled before scoring',
                runner={p.name:sha(p) for p in HERE.glob('*.py')},
                combined=git('rev-parse', HEAD), plan=sha(HERE/'plan.md'), patch=sha(HERE/f'{pr}.patch'),
                platform=platform.platform(), python=platform.python_version(),
                tools=[sp.check_output([tool,'-V'], env=ENV, text=True).strip() for tool in ['rustc','cargo']],
                inventory={}, runs=[], outcome={})
    data['qualified'] = qualified(pr, builds)
    if not data['qualified']:
        data['outcome'] = dict.fromkeys(MODES, 'unconfirmed')
        save(HERE/f'{pr}.json', data)
        return
    rng = random.Random(757)
    for mode in MODES:
        for arm in ARMS:
            ids, check = [select(binary(pr, mode, side), pr, mode, arm) for side in SIDES]
            assert ids == check
            data['inventory'][mode+'-'+arm] = ids
        original = set(data['inventory'][mode+'-baseline'])
        combined = set(data['inventory'][mode+'-combined'])
        assert original <= combined
        assert sorted(n.split('::')[-1] for n in combined-original) == ([ADDED] if pr == '690' else [])
        for repeat in [1, 2]:
            sides = rng.sample(SIDES, 2)
            arms = rng.sample(ARMS, 2)
            for side in sides:
                key = binary(pr, mode, side)
                for arm in arms:
                    ids = data['inventory'][mode+'-'+arm]
                    label = f'{pr}-{mode}-{repeat}-{side}-{arm}'
                    row, text = command(label, OUT/BASE, [OUT/key, '--exact', '--test-threads=1', *ids])
                    row.pop('argv')
                    verdict, actual = evaluate(text, row['exit'], ids)
                    row.update(binary=key, mode=mode, rep=repeat, side=side, arm=arm, verdict=verdict,
                               failed=[n for n,v in actual.items() if v=='FAILED'], actual_count=len(actual))
                    if verdict not in ['pass', 'matching']:
                        row['actual'] = actual
                    if verdict != 'pass':
                        row['diagnostic'] = text.partition('failures:')[2][:1600]
                    data['runs'].append(row)
        data['outcome'][mode] = classify(data['runs'], mode)
    save(HERE/f'{pr}.json', data)
    print(pr, data['outcome'])


if __name__ == '__main__':
    from run import source
    assert source('614a979c0', 'test-support/study/runtime/plan.md') == (HERE/'plan.md').read_text()
    for pr in sys.argv[1:] or FIX:
        score(pr)
