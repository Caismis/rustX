#!/usr/bin/env python3
"""Replay native lifecycle observations against the checked-in TLC transition relations."""

import argparse
from copy import deepcopy
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from formal_checks import JAR, ROOT
from prepare_native_tests import prepare
from trace_cases import APPROVALS, PACKAGES_BY_ROLE, TESTS, histories, role_for
from verify_lifecycles import CASES, SKILLS


def replay(model, steps):
    directory = (ROOT / "docs/fleet/verification" if model == "FleetLanes" else
                 SKILLS / f"verify-{CASES[model][0]}" / "model")
    constants = ['CONSTANT Fault = "none"'] if model == "FleetLanes" else [
        line for line in (directory / f"{model}.cfg").read_text().splitlines()
        if line.startswith("CONSTANT ")]
    with TemporaryDirectory() as tmp:
        work = Path(tmp)
        shutil.copy(directory / f"{model}.tla", work)
        branches = "\n".join(
            f"    \\/ /\\ cursor = {i} /\\ Next /\\ ({step}) /\\ cursor' = {i+1}"
            for i, step in enumerate(steps))
        (work / "Replay.tla").write_text(f"""---- MODULE Replay ----
EXTENDS {model}
VARIABLE cursor
StartTrace == Init /\\ cursor = 0
TraceStep ==
{branches}
====
""")
        (work / "Replay.cfg").write_text("INIT StartTrace\nNEXT TraceStep\n" + "\n".join(constants) + "\n")
        result = subprocess.run(["java", "-XX:+UseParallelGC", "-Xmx1g", "-jar", str(JAR),
                                 "-workers", "1", "-deadlock", "-dump", "reachable", "Replay"],
                                cwd=work, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if result.returncode or "Model checking completed. No error has been found." not in result.stdout:
            raise RuntimeError(result.stdout)
        states = (work / "reachable.dump").read_text()
        return max(map(int, re.findall(r"^/\\ cursor = (\d+)$", states, re.M)))


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def transport(events):
    data, control, generations = [], [], []
    observed = set()
    for event in events:
        require(isinstance(event, list) and len(event) == 2, 'invalid transport observation')
        kind, value = event
        if kind == "reserve":
            require(value in ("Reserved", "Detached"), "unexpected reservation phase")
            yield f'ReserveData /\\ phase = "{value.lower()}"'
        elif kind == "pair":
            require(isinstance(value, list) and len(value) == 3, 'invalid pair')
            d, c, generation = value
            require(all(isinstance(lane, str) and re.fullmatch(r'conn-[0-9a-f]{32}', lane)
                        for lane in (d, c)), 'invalid lane')
            require(isinstance(generation, str) and re.fullmatch(r'[1-9][0-9]{0,19}', generation)
                    and int(generation) < 2**64, 'invalid generation')
            require(d != c and d not in data + control and c not in data + control, "lane reuse")
            data.append(d)
            control.append(c)
            generations.append(generation)
            n = len(data)
            yield f"PairControl /\\ owner'.data = {n} /\\ owner'.control = {n+2} /\\ owner'.generation = {generations.index(generation)+1}"
        elif kind == "detach":
            yield f"LoseControl /\\ owner.control = {control.index(value)+3}"
        elif kind == "close":
            require(isinstance(value, list) and len(value) == 2, 'invalid close')
            old, live = value
            lane = data.index(old) + 1
            live_lane = data.index(live) + 1
            require(lane < live_lane, 'expected predecessor close')
            yield f"CloseData(Pair({lane})) /\\ closedBy' = {lane} /\\ owner'.data = {live_lane}"
        elif kind == "dispatch":
            lane = data.index(value) + 1
            if lane == 2:
                observed.add('successor dispatch')
            yield f"Dispatch(Pair({lane})) /\\ dispatched' = {lane}"
        elif kind == "closing":
            yield f"BeginClose /\\ owner.control = {control.index(value)+3}"
        elif kind == "confirm":
            pair = control.index(value) + 1
            yield f"Confirm(Pair({pair})) /\\ confirmed' = {pair+2}"
        else:
            raise ValueError(kind)
        observed.add(kind)
    require({'reserve', 'detach', 'close', 'successor dispatch', 'closing', 'confirm'} <= observed,
            'incomplete reconnect')


def background(events):
    job = outcome = None
    failures = 0
    finished = False
    for kind, value in events:
        require(not finished, 'event after publication settlement')
        if kind == 'ownership':
            require(job is None and value['type'] == 'background_execution_committed', 'unexpected ownership')
            job = value['execution_id']
            require(job, 'missing execution identity')
            yield 'Commit'
        elif kind == 'verdict':
            owner, verdict = value
            require(job and owner == job and outcome is None, 'foreign or duplicate verdict')
            outcome = verdict['type']
            require(outcome in ('success', 'cancelled'), 'verdict outside model')
            yield f'Finish /\\ evidence\' = "{outcome}"'
        elif kind == 'publication':
            owner, retry, receipt = value
            require(outcome and owner == job, 'publication without owning executor verdict')
            require(retry is bool(failures), 'publication does not match pending candidate')
            if receipt is None:
                failures += 1
                yield 'Fail /\\ inbound\' = 0'
            else:
                expected = 'succeeded' if outcome == 'success' else 'cancelled'
                require(receipt['type'] == 'background_terminal_published' and receipt['execution_id'] == job
                        and receipt['message_id'] and receipt['state'] == expected, 'inconsistent terminal receipt')
                yield 'Publish /\\ phase\' = "terminal" /\\ inbound\' = 1'
                finished = True
        elif kind == 'abandoned':
            require(job and value == job and failures, 'foreign or premature abandonment')
            yield 'phase = "abandoned" /\\ inbound = 0'
            finished = True
        else:
            raise ValueError(kind)
    require(finished, 'missing publication settlement')


def fleet(events):
    kind, post = events[0]
    require(kind == 'post' and len(post['recipients']) == 2 and post['sender'] == {'kind': 'user'}, 'expected user broadcast')
    keys = [':'.join(['fleet', post['fleet_id'], post['run_id'], post['message_id'], m['membership_id']])
            for m in post['recipients']]
    workers, accepted = [], []
    unavailable = saw_failure = False
    for kind, (worker, key, first, second) in events[1:]:
        if worker not in workers:
            workers.append(worker)
        w = workers.index(worker) + 1
        require(w <= 2 and key in keys, 'worker or membership outside model')
        t = 'AB'[keys.index(key)]
        if kind == 'lookup':
            eligible, receipt = first, second
            require(eligible and receipt in (False, None), 'ineligible or already delivered')
            if (receipt is None) != unavailable:
                yield 'ToggleFailure'
                unavailable = not unavailable
            known = '~Known' if receipt is None else 'Known'
            yield f'Lookup({w}, <<1,"{t}">>) /\\ {known}("{t}") /\\ Sender(1) = "User" /\\ run = PostRun[1] /\\ ~Seen(1,"{t}")'
            if receipt is None:
                saw_failure = True
                yield f'Retry({w})'
        else:
            message_id, receipt_id = first, second
            require(kind == 'accepted' and message_id and message_id == receipt_id, 'missing or foreign receipt')
            accepted.append(key)
            yield f'Commit({w},1,"{t}") /\\ Seen(1,"{t}")\''
    require(saw_failure and len(workers) == 2 and sorted(accepted) == sorted(keys), 'incomplete delivery')


def goal(events):
    created = expected = admitted = attempt = None
    history = []
    adopted = reopened = paused = cancelled = False
    for kind, value in events:
        if kind == 'created':
            require(created is None, 'duplicate creation snapshot')
            created = value
            ref = created['reference']
            require(ref['id'] and ref['revision'] == 1 and created['phase'] == 'active'
                    and created['activation'] == 'armed' and created['last_round_message_id'] is None
                    and created['autonomous_rounds_consumed'] == 0 and created['autonomous_round_budget'] > 0
                    and created['objective'] and created['origin'] and created['blocked_reason'] is None,
                    'invalid creation snapshot')
            continue
        require(kind == 'goal_reload' and created and not cancelled, 'unexpected Goal observation')
        journal, snapshot = value
        require(journal[:len(history)] == history, 'changed Goal history')
        for entry in journal[len(history):]:
            require(entry['sequence'] == len(history) + 1, 'missing or reordered journal entry')
            history.append(entry)
            event = entry['event']
            tag = event['type']
            if tag == 'goal':
                fact = event['fact']
                if fact['kind'] == 'round_admitted':
                    require(expected and not admitted and fact['previous'] == ref
                            and fact['current'] == dict(ref, revision=ref['revision']+1)
                            and fact['message_id'], 'foreign Goal admission')
                    admitted = fact
                    expected = dict(created, reference=fact['current'], autonomous_rounds_consumed=1,
                                    last_round_message_id=fact['message_id'])
                    yield f"Commit(0,1) /\\ journal'[1].round = {fact['round']} /\\ journal'[1].round = used + 1 /\\ pending' = 1"
                elif fact['kind'] == 'written' and fact['change'] == 'create':
                    require(expected is None and fact['previous'] is None and fact['current'] == ref
                            and fact['phase'] == created['phase'], 'foreign Goal creation')
                    expected = created
                    yield f"Observe(1) /\\ used = {created['autonomous_rounds_consumed']}"
                else:
                    require(attempt and not paused and fact['kind'] == 'written' and fact['change'] == 'pause'
                            and fact['previous'] == admitted['current'] and fact['phase'] == 'paused'
                            and fact['current'] == dict(ref, revision=ref['revision']+2), 'foreign Goal pause')
                    paused = True
                    expected = dict(expected, reference=fact['current'], phase=fact['phase'], activation='disarmed')
            elif tag == 'inbound_turn_adopted':
                require(admitted and not adopted and event['message_ids'] == [admitted['message_id']], 'foreign adoption')
                adopted = True
                yield "Adopt /\\ running' = 1"
            elif tag == 'attempt_started':
                require(reopened and not attempt and event['attempt_id'], 'unexpected recovered attempt')
                attempt = event['attempt_id']
            elif tag in ('attempt_completed', 'attempt_failed'):
                raise ValueError(f'conflicting Goal settlement: {tag}')
            elif tag == 'attempt_cancelled':
                require(paused and not cancelled and event['attempt_id'] == attempt
                        and event['reason'] == 'user_requested', 'foreign interruption')
                cancelled = True
        require(adopted and snapshot == expected, 'foreign Goal reload')
        used = snapshot['autonomous_rounds_consumed']
        if not reopened:
            reopened = True
            yield 'Crash'
            yield f"Reopen /\\ running' = 1 /\\ used' = {used}"
        else:
            require(cancelled, 'missing interruption')
            yield f"Interrupt /\\ running = 1 /\\ running' = 0 /\\ ~armed' /\\ revision' = 2 /\\ used' = {used}"
    require(cancelled, 'incomplete Goal history')


def agent(events, first=None):
    kind, history = events[-1]
    require(kind == 'agent' and events[:-1] in ([], [['cancel_at_retry', True]]), 'missing Agent history')
    cancel = len(events) == 2
    calls, commits, requests = [], [], []
    attempt = request = finish = None
    scheduled = 0
    for index, event in enumerate(history):
        kind = event['type']
        if kind == 'attempt_started':
            attempt = event['attempt_id']
            yield 'AdmitAttempt'
        elif kind == 'turn_started':
            scheduled = 0
            finish = None
            yield 'BeginLogicalStep'
        elif kind == 'model_request_started' and event['owner']['type'] == 'agent':
            request = event
            identity = event['owner']['identity']
            require(identity['attempt_id'] == attempt and event['request_id'] not in requests, 'foreign or repeated request')
            requests.append(event['request_id'])
            ordinal = identity['retry_number']
            require(ordinal == scheduled, 'unexpected retry ordinal')
            yield f"CommitRequestStart /\\ s'.starts = {ordinal+1}"
        elif kind in ('model_request_completed', 'model_request_failed') and event['owner']['type'] == 'agent':
            require(request and event['request_id'] == request['request_id'] and event['owner'] == request['owner'],
                    'provider result without matching authorization')
            request = None
            yield 'DispatchProvider'
            if kind == 'model_request_completed':
                finish = event['finish_reason']['type']
                require(finish in ('stop', 'tool_calls'), 'unsupported provider result')
                yield 'ReceiveText' if finish == 'stop' else 'AcceptToolBatch(FALSE)'
        elif kind == 'assistant_message_committed' and finish == 'stop':
            yield 'PassTextCancellationCheck'
            yield 'CommitFinalOutput'
        elif kind == 'turn_completed' and finish == 'tool_calls':
            yield 'FinishTools'
            yield 'FinishToolTurn'
        elif kind == 'model_retry_scheduled':
            require(event['failed_request_id'] == requests[-1], 'retry for another request')
            recovery = {'transient_backoff': 'transient', 'context_overflow_compact': 'overflow',
                        'corrective_generation': 'corrective'}[event['recovery']]
            scheduled = event['retry_number']
            yield f'Retry("{recovery}") /\\ Used\' = {scheduled}'
            if cancel:
                yield 'RequestCancel'
        elif kind == 'tool_call_requested':
            calls.append(event['tool_call_id'])
            require(len(set(calls)) == len(calls) <= 2, 'duplicate or out-of-bound call')
            require(finish == 'tool_calls', 'tool without provider batch')
        elif kind in ('tool_execution_started', 'tool_execution_completed'):
            if first and kind == 'tool_execution_started':
                require(event['tool_call_id'] == first, f'expected {first} first')
                first = None
            call = calls.index(event['tool_call_id']) + 1
            action = 'StartTool' if kind == 'tool_execution_started' else 'ResolveTool'
            yield f'{action}({call})'
        elif kind == 'tool_message_committed':
            commits.append(calls.index(event['tool_call_id']) + 1)
            if len(commits) == 2:
                require(history[index-1]['type'] == kind, 'nonadjacent commits cannot form a batch')
                yield f"CommitToolBatch /\\ s'.canonical = <<{commits[0]}, {commits[1]}>>"
        elif kind == 'attempt_cancelled':
            require(cancel and scheduled == 1, 'missing cancellation at retry frontier')
            yield 'CancelAtCheckpoint'
        elif kind == 'attempt_failed':
            yield 'SelectModelFailure'
    require(not first, 'missing approved batch')
    require(requests and (len(commits) == len(calls) == 2 or (not calls and scheduled)), 'incomplete Agent trace')
    terminal = 'attempt_cancelled' if cancel else 'attempt_completed' if calls else 'attempt_failed'
    require(history[-1]['type'] == terminal and history[-1]['attempt_id'] == attempt, 'missing attempt settlement')
    outcome = {'attempt_cancelled': 'Cancelled', 'attempt_failed': 'Failed', 'attempt_completed': 'Completed'}[terminal]
    yield 'SettleMachine'
    yield f'PublishTerminal /\\ s\'.outcome = "{outcome}"'


PROJECT = {'AgentLoop': agent, 'GoalLifecycle': goal, 'FleetLanes': fleet,
           'ExecutionTransport': transport, 'BackgroundJob': background}


def compare(model, test, events):
    if test != APPROVALS:
        return compare_history(model, test, events)
    names = histories(test)
    if len(events) != len(names):
        missing = names[len(events)] if len(events) < len(names) else f'{test}::extra_history'
        raise ValueError(f'{missing} first unmatched prefix 1: expected {len(names)} histories, got {len(events)}')
    for name, event, first in zip(names, events, ('call-a', 'call-b'), strict=True):
        compare_history(model, name, [event], first)


def compare_history(model, test, events, first=None):
    steps = []
    try:
        steps.extend(agent(events, first) if first else PROJECT[model](events))
        require(steps, 'no observations')
    except (KeyError, IndexError, TypeError, ValueError) as error:
        matched = replay(model, steps) if steps else 0
        raise ValueError(f'{test} first unmatched prefix {matched+1}, projected {steps[:matched+1]}, {error}') from error
    matched = replay(model, steps)
    if matched != len(steps):
        raise ValueError(f'{test} first unmatched prefix {matched+1}: {steps[:matched+1]}')
    negative_control(model, test, events, steps)


def negative_control(model, test, events, steps):
    damaged = steps.copy()
    altered = deepcopy(events)
    if model == 'AgentLoop':
        if 'RequestCancel' in steps:
            bad = steps.index('RequestCancel') + 1
            damaged[bad] = 'CommitRequestStart'
        elif 'AcceptToolBatch(FALSE)' in steps:
            bad = next(i for i, step in enumerate(steps) if step.startswith('CommitToolBatch'))
            commits = [e for e in altered[-1][1] if e['type'] == 'tool_message_committed']
            commits[0]['tool_call_id'], commits[1]['tool_call_id'] = commits[1]['tool_call_id'], commits[0]['tool_call_id']
            damaged = list(agent(altered))
        else:
            bad = next(i for i, step in enumerate(steps) if step.startswith('Retry("overflow")'))
            for e in altered[-1][1]:
                if e['type'] == 'model_retry_scheduled' and e['recovery'] == 'transient_backoff':
                    e['recovery'] = 'context_overflow_compact'
                    break
            damaged = list(agent(altered))
    elif model == 'BackgroundJob':
        bad = next(i for i, step in enumerate(steps) if step.startswith(('Fail ', 'Publish ')))
        damaged[bad] = 'Publish /\\ inbound\' = 0'
    elif model == 'FleetLanes':
        bad = steps.index('Retry(2)')
        damaged[bad] = 'Commit(2,1,"B")'
    elif model == 'GoalLifecycle':
        bad = next(i for i, step in enumerate(steps) if step.startswith('Commit('))
        for kind, value in altered:
            if kind == 'goal_reload':
                for entry in value[0]:
                    event = entry['event']
                    if event['type'] == 'goal' and event['fact']['kind'] == 'round_admitted':
                        event['fact']['round'] -= 1
        damaged = list(goal(altered))
    else:
        bad = next(i for i, (kind, _) in enumerate(altered) if kind == 'confirm')
        altered[bad][1] = next(value for kind, value in altered if kind == 'detach')
        damaged = list(transport(altered))
    rejected = replay(model, damaged)
    require(rejected == bad, f'{test} negative control expected prefix {bad+1}, got {rejected+1}')
    print(f'{model} {test}: matched {len(steps)}, negative control rejected at {bad+1}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('models', nargs='*', metavar='MODEL')
    parser.add_argument('--prepared', type=Path, help='directory containing the extracted root, member and helpers archives')
    args = parser.parse_args()
    models = args.models or list(TESTS)
    for model in models:
        if model not in TESTS:
            parser.error(f'unknown model {model}')
    harnesses = {}
    if args.prepared:
        from trace_artifacts import prepared_harnesses
        harnesses = prepared_harnesses(args.prepared)
    for model in models:
        role = role_for(model)
        if args.prepared is None and role not in harnesses:
            cargo = ['cargo', 'test', '--locked', '--all-features', '-p', PACKAGES_BY_ROLE[role], '--lib', '--no-run']
            _, (harness,) = prepare([sys.argv[0], *cargo], ROOT)
            harnesses[role] = harness
        for test in TESTS[model]:
            output = subprocess.run([harnesses[role], '--exact', test, '--nocapture', '--test-threads=1'],
                                    env=dict(os.environ, RUSTX_TLC_TRACE='1'), cwd=ROOT,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            if output.returncode or 'test result: ok. 1 passed;' not in output.stdout:
                raise RuntimeError(output.stdout)
            events = [json.loads(line.split('TLC_OBS ', 1)[1]) for line in output.stdout.splitlines() if 'TLC_OBS ' in line]
            compare(model, test, events)


if __name__ == '__main__':
    main()
