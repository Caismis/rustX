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
from verify_lifecycles import CASES, PACKAGES, SKILLS

TESTS = {
    "AgentLoop": ["parallel_tool_results_commit_in_canonical_call_order",
                  "transient_and_overflow_recovery_share_ordinal_and_budgets",
                  "cancellation_at_retry_start_frontier_uses_normal_arbitration"],
    "FleetLanes": ["fleet_workers_confirm_delivery_after_unavailable_lookup"],
    "BackgroundJob": ["first_publication_failure_is_retried_by_the_production_runner",
                      "exhausted_publication_budget_retains_candidate_and_reports_failure"],
    "GoalLifecycle": ["goal350_process_death_after_adoption_interrupt_pauses_without_refund"],
    "ExecutionTransport": CASES["ExecutionTransport"][1],
}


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
    for kind, value in events:
        if kind == "reserve":
            require(value in ("Reserved", "Detached"), "unexpected reservation phase")
            yield f'ReserveData /\\ phase = "{value.lower()}"'
        elif kind == "pair":
            d, c, generation = value
            require(d != c and d not in data + control and c not in data + control, "lane reuse")
            data.append(d)
            control.append(c)
            generations.append(generation)
            n = len(data)
            yield f"PairControl /\\ owner'.data = {n} /\\ owner'.control = {n+2} /\\ owner'.generation = {generations.index(generation)+1}"
        elif kind == "detach":
            yield f"LoseControl /\\ owner.control = {control.index(value)+3}"
        elif kind == "close":
            old, live = value
            lane = data.index(old) + 1
            yield f"CloseData(Pair({lane})) /\\ closedBy' = {lane} /\\ owner'.data = {data.index(live)+1}"
        elif kind == "dispatch":
            lane = data.index(value) + 1
            yield f"Dispatch(Pair({lane})) /\\ dispatched' = {lane}"
        elif kind == "closing":
            yield f"BeginClose /\\ owner.control = {control.index(value)+3}"
        elif kind == "confirm":
            pair = control.index(value) + 1
            yield f"Confirm(Pair({pair})) /\\ confirmed' = {pair+2}"
        else:
            raise ValueError(kind)
    require([k for k, _ in events] == ['reserve', 'pair', 'detach', 'reserve', 'pair', 'close',
                                        'dispatch', 'closing', 'confirm'], "incomplete reconnect")


def background(events):
    (start, job), (finish, (owner, verdict)), first, retry, (end, receipt) = events
    require(start == 'job' and job, 'missing job admission')
    yield 'Commit'
    require(owner == job and finish == 'verdict', 'missing executor verdict')
    require(verdict['type'] in ('success', 'cancelled'), 'verdict outside model')
    yield f'Finish /\\ evidence\' = "{verdict["type"]}"'
    if retry[1][1]:
        require(end == 'receipt' and receipt[0] and receipt[1] == f'background-terminal:{job}', 'missing durable receipt')
        terminal = 'terminal'
    else:
        require(end == 'abandoned' and receipt == [job, 0], 'missing abandonment')
        terminal = 'abandoned'
    for i, (kind, (execution, ok)) in enumerate((first, retry)):
        require(kind == 'publication' and execution == job, 'publication owner')
        phase = 'retry' if i else 'publishing'
        target = terminal if i else 'retry'
        yield (f'{"Publish" if ok else "Fail"} /\\ phase = "{phase}" '
               f'/\\ phase\' = "{target}" /\\ inbound\' = {int(i == 1 and end == "receipt")}')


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
    (create, snapshot), (written, initial), (admit, fact), (adopt, messages), (recover, before), (interrupt, after) = events
    require(create == 'created' and snapshot['reference'] == initial['current'], 'missing prior snapshot')
    previous = snapshot['autonomous_rounds_consumed']
    require(written == admit == 'goal' and initial['change'] == 'create' and fact['kind'] == 'round_admitted', 'missing admission')
    ref = initial['current']
    require(ref == fact['previous'] and fact['current'] == dict(ref, revision=ref['revision']+1), 'foreign Goal reference')
    message = fact['message_id']
    require(message, 'missing continuation identity')
    yield f'Observe(1) /\\ used = {previous}'
    yield f"Commit(0,1) /\\ journal'[1].round = {fact['round']} /\\ journal'[1].round = used + 1 /\\ pending' = 1"
    require(messages == [message] and adopt == 'adopt', 'foreign adoption')
    yield 'Adopt /\\ running\' = 1'
    require(recover == 'recovered_after_kill' and before['reference'] == fact['current'] and before['last_round_message_id'] == message, 'foreign recovery')
    yield 'Crash'
    yield f"Reopen /\\ running' = 1 /\\ used' = {before['autonomous_rounds_consumed']}"
    require(interrupt == 'interrupt' and after['phase'] == 'paused' and after['activation'] == 'disarmed'
            and after['last_round_message_id'] == message
            and after['reference'] == dict(ref, revision=ref['revision']+2), 'foreign interruption')
    yield f"Interrupt /\\ running = 1 /\\ running' = 0 /\\ ~armed' /\\ revision' = 2 /\\ used' = {after['autonomous_rounds_consumed']}"


def agent(events):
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
    require(requests and (len(commits) == len(calls) == 2 or (not calls and scheduled)), 'incomplete Agent trace')
    terminal = 'attempt_cancelled' if cancel else 'attempt_completed' if calls else 'attempt_failed'
    require(history[-1]['type'] == terminal and history[-1]['attempt_id'] == attempt, 'missing attempt settlement')
    outcome = {'attempt_cancelled': 'Cancelled', 'attempt_failed': 'Failed', 'attempt_completed': 'Completed'}[terminal]
    yield 'SettleMachine'
    yield f'PublishTerminal /\\ s\'.outcome = "{outcome}"'


PROJECT = {'AgentLoop': agent, 'GoalLifecycle': goal, 'FleetLanes': fleet,
           'ExecutionTransport': transport, 'BackgroundJob': background}


def compare(model, test, events):
    steps = []
    try:
        for step in PROJECT[model](events):
            steps.append(step)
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
        bad = 2
        del damaged[bad]
    elif model == 'FleetLanes':
        bad = steps.index('Retry(2)')
        damaged[bad] = 'Commit(2,1,"B")'
    elif model == 'GoalLifecycle':
        bad = 1
        altered[2][1]['round'] -= 1
        damaged = list(goal(altered))
    else:
        bad = len(steps)-1
        altered[-1][1] = altered[1][1][1]
        damaged = list(transport(altered))
    rejected = replay(model, damaged)
    require(rejected == bad, f'{test} negative control expected prefix {bad+1}, got {rejected+1}')
    print(f'{model} {test}: matched {len(steps)}, negative control rejected at {bad+1}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('models', nargs='*', metavar='MODEL')
    models = parser.parse_args().models or list(TESTS)
    for model in models:
        if model not in TESTS:
            parser.error(f'unknown model {model}')
    harnesses = {}
    for model in models:
        package = PACKAGES['ExecutionTransport'] if model == 'ExecutionTransport' else 'rustx'
        if package not in harnesses:
            cargo = ['cargo', 'test', '--locked', '--all-features', '-p', package, '--lib', '--no-run']
            _, (harness,) = prepare([sys.argv[0], *cargo], ROOT)
            harnesses[package] = harness
        for test in TESTS[model]:
            output = subprocess.run([harnesses[package], test, '--nocapture', '--test-threads=1'],
                                    env=dict(os.environ, RUSTX_TLC_TRACE='1'), cwd=ROOT,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            if output.returncode or 'test result: ok. 1 passed;' not in output.stdout:
                raise RuntimeError(output.stdout)
            events = [json.loads(line.split('TLC_OBS ', 1)[1]) for line in output.stdout.splitlines() if 'TLC_OBS ' in line]
            compare(model, test, events)


if __name__ == '__main__':
    main()
