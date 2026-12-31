#!/usr/bin/env python3
"""Check seeded nightly GoalDomain histories against GoalLifecycle with TLC."""

import argparse
from copy import deepcopy
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory

from formal_checks import JAR, ROOT

MODEL = ROOT / '.agents/skills/verify-goal-lifecycle/model'
TEST = 'goal::tests::nightly_goal_history'


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def natural(value):
    require(type(value) is int and value >= 0, f'invalid natural number {value!r}')
    return value


def goal(history):
    require(history and history[0]['action'] == 'create' and history[-1]['action'] == 'reopen',
            'missing creation or final reopen')
    initial = history[0]['goal']
    ref = initial['reference']
    require(ref['id'] and ref['revision'] == 1 and initial['objective'] and initial['origin']
            and initial['blocked_reason'] is None and initial['autonomous_round_budget'] == 2,
            'invalid initial Goal')
    previous = None
    journal = []
    message = None
    for observation in history:
        action = observation['action']
        snapshot = observation['goal']
        pending = observation['pending']
        entries = observation['journal']
        require(entries[:len(journal)] == journal, 'rewritten journal')
        if action in ('reopen', 'rollback', 'retry'):
            require(entries == journal and snapshot == previous['goal'] and pending == previous['pending'],
                    f'changed durable state on {action}')
            if action == 'reopen':
                yield 'Crash'
                yield 'Reopen'
            continue

        current = snapshot['reference']
        require(len(entries) == len(journal) + 1 and entries[-1]['sequence'] == len(entries),
                f'expected one journal entry on {action}')
        journal = entries
        event = journal[-1]['event']
        if action == 'adopt':
            require(message and event == dict(type='inbound_turn_adopted', message_ids=[message]),
                    'adoption of foreign message')
            step = "Adopt /\\ running' = 1"
        else:
            require(event['type'] == 'goal', 'missing Goal fact')
            fact = event['fact']
            require((action == 'create') == (previous is None), 'duplicate creation')
            require(fact['current'] == current
                    and fact['previous'] == (previous['goal']['reference'] if previous else None),
                    'foreign Goal revision')
            if action == 'admit':
                require(fact['kind'] == 'round_admitted' and fact['message_id'] and message is None,
                        'invalid admission')
                message = fact['message_id']
                step = f"Commit(0,1) /\\ journal'[1].round = {natural(fact['round'])}"
            else:
                require(fact['kind'] == 'written' and fact['change'] == action
                        and fact['phase'] == snapshot['phase'], 'unexpected Goal write')
                step = {'create': 'Observe(1)', 'disarm': 'Disarm', 'pause': 'Interrupt'}[action]

        used = natural(snapshot['autonomous_rounds_consumed'])
        revision = natural(current['revision'])
        armed = {'armed': 'TRUE', 'disarmed': 'FALSE'}[snapshot['activation']]
        require(snapshot == dict(initial, reference=dict(ref, revision=revision), last_round_message_id=message,
                                 phase='paused' if action == 'pause' else 'active',
                                 autonomous_rounds_consumed=used, activation=snapshot['activation']),
                'inconsistent Goal snapshot')
        require(pending == [] or (message and pending == [message]), 'foreign pending message')
        yield (f"{step} /\\ revision' + 1 = {revision} /\\ used' = {used} "
               f"/\\ armed' = {armed} /\\ pending' = {len(pending)}")
        previous = observation
    require(message, 'no admitted round')


def replay(paths):
    predicates = {}
    sequences = []
    for path in paths:
        indices = [str(predicates.setdefault(step, len(predicates) + 1)) for step in path]
        sequences.append('<<' + ','.join(indices) + '>>')
    branches = '\n'.join(f'       \\/ /\\ Paths[history][cursor+1] = {index} /\\ {step}'
                         for step, index in predicates.items())
    with TemporaryDirectory() as tmp:
        work = Path(tmp)
        shutil.copy(MODEL / 'GoalLifecycle.tla', work)
        (work / 'Replay.tla').write_text(f'''---- MODULE Replay ----
EXTENDS GoalLifecycle
VARIABLES history, cursor
Paths == <<{','.join(sequences)}>>
StartTrace == Init /\\ history \\in DOMAIN Paths /\\ cursor = 0
TraceStep ==
    /\\ cursor < Len(Paths[history])
    /\\ history' = history /\\ cursor' = cursor + 1
    /\\ Next
    /\\
{branches}
====
''')
        config = (MODEL / 'GoalLifecycle.cfg').read_text()
        (work / 'Replay.cfg').write_text(config.replace('INIT Init', 'INIT StartTrace')
                                         .replace('NEXT Next', 'NEXT TraceStep'))
        result = subprocess.run(['java', '-XX:+UseParallelGC', '-Xmx1g', '-jar', str(JAR),
                                 '-workers', '1', '-deadlock', '-dump', 'reachable', 'Replay'],
                                cwd=work, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if result.returncode or 'Model checking completed. No error has been found.' not in result.stdout:
            raise RuntimeError(result.stdout)
        states = (work / 'reachable.dump').read_text()
        matched = [None] * len(paths)
        for state in states.split('State ')[1:]:
            fields = dict(re.findall(r'^/\\ (history|cursor) = (\d+)$', state, re.M))
            index = int(fields['history']) - 1
            matched[index] = max(matched[index] or 0, int(fields['cursor']))
        require(None not in matched, 'missing history in TLC dump')
        return matched


def verify(histories):
    paths = []
    for index, history in enumerate(histories, 1):
        try:
            paths.append(list(goal(history)))
        except (KeyError, IndexError, TypeError, ValueError) as error:
            raise ValueError(f'history {index}: {error}\n{json.dumps(history)}') from error

    damaged = deepcopy(histories[0])
    for observation in damaged:
        for entry in observation['journal']:
            fact = entry['event'].get('fact', {})
            if fact.get('kind') == 'round_admitted':
                fact['round'] = 0
    bad = next(i for i, step in enumerate(paths[0]) if step.startswith('Commit('))
    *matched, rejected = replay([*paths, list(goal(damaged))])
    for index, (path, count) in enumerate(zip(paths, matched, strict=True), 1):
        if count != len(path):
            raise ValueError(f'history {index} first unmatched prefix {count+1}: {path[:count+1]}\n'
                             f'{json.dumps(histories[index-1])}')
    require(rejected == bad, f'expected rejection at admission {bad+1}, got {rejected+1}')
    distinct = len(set(map(tuple, paths)))
    print(f'GoalLifecycle matched {len(paths)} histories, {distinct} distinct TLC paths, {sum(matched)} steps, '
          f'negative control rejected at step {bad+1} (admission)')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--seed', type=int, required=True)
    parser.add_argument('--cases', type=int, default=128)
    args = parser.parse_args()
    if not 0 <= args.seed < 2**64 or not 0 < args.cases < 2**32:
        parser.error('expected a u64 seed and a positive u32 case count')
    print(f'GoalLifecycle --seed {args.seed} --cases {args.cases}', flush=True)
    env = dict(os.environ, PROPTEST_RNG_SEED=str(args.seed), PROPTEST_CASES=str(args.cases))
    if 'CARGO_ENCODED_RUSTFLAGS' in env:
        env['CARGO_ENCODED_RUSTFLAGS'] += '\x1f--cfg\x1frustx_nightly'
    else:
        env['RUSTFLAGS'] = f"{env.get('RUSTFLAGS', '')} --cfg rustx_nightly".strip()
    result = subprocess.run(['cargo', 'test', '--locked', '-p', 'rustx', '--lib', '--',
                             '--ignored', '--exact', TEST, '--nocapture'], cwd=ROOT,
                            env=env, stdout=subprocess.PIPE, text=True)
    if result.returncode or 'test result: ok. 1 passed;' not in result.stdout:
        raise RuntimeError(result.stdout)
    histories = [json.loads(line.split('TLC_OBS ', 1)[1]) for line in result.stdout.splitlines()
                 if 'TLC_OBS ' in line]
    require(len(histories) == args.cases, f'expected {args.cases} histories, got {len(histories)}')
    verify(histories)


if __name__ == '__main__':
    main()
