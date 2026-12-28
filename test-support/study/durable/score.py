"""Execute the preregistered focused schedule and retain all diagnostics."""
import json
import random
import re
import sys
from pathlib import Path
from run import BASE, FULL, FIX, WORK, HERE, command

GOAL = 'goal350_process_death_after_adoption_interrupt_pauses_without_refund'
FILTER = {
    366: r'process_death::conformance::goal(84|350)|extensions::goal(350|351_interrupting|351_cancelling)|recovery::.*goal350|goal_lifecycle::',
    671: r'::protocol::history::[^:]+$|trace_observation::tests::.*immutable_history_cut',
    672: r'::configuration::plugins::|::configuration::automatic_commit::.*membership',
}
HOLD = re.compile('goal350_|durable_trace_reads_|durable_trace_security_|forked_lineage_ancestor_and_local_suffix|immutable_history_cut|new_session_does_not_prepare|automatic_commit::.*membership')


def select(ids, case, mode, suite):
    additions = ('inbox::tests::goal_lifecycle::', 'every_mutation_checks_both_parts_of_the_observed_reference',
                 'budget_and_resume_guards_at_consumption_and_revision_limits')
    return [i for i in ids if re.search(FILTER[case], i) and 'witness' not in i
            and (suite == FULL or not any(key in i for key in additions))
            and (mode == 'retention' or not HOLD.search(i))]


def inventory(name, root, case, mode, suite):
    binary = WORK / (name+'.bin')
    text, rc = command(root, 'list-'+name, [binary, '--list'])
    assert not rc
    return select([line[:-6] for line in text.splitlines() if line.endswith(': test')], case, mode, suite)


def trace(root, binary, test, prefix, rng):
    out, rc = command(root, prefix+'-native', [binary, '--exact', test, '--nocapture', '--test-threads=1'],
                      STUDY_CAPTURE='1', RUSTX_TLC_TRACE='1')
    events = [json.loads(line.split('TLC_OBS ',1)[1]) for line in out.splitlines() if 'TLC_OBS ' in line]
    if rc or len(events) != 6:
        return
    source = WORK / (prefix+'.events')
    source.write_text(json.dumps(events))
    for arm in rng.sample(['all','omit'], 2):
        command(root, prefix+'-'+arm, [sys.executable, HERE/'score.py', arm, source, test])


def replay():
    sys.path.insert(0, str(Path.cwd()/'test-support'))
    import verify_traces
    events = json.loads(Path(sys.argv[2]).read_text())
    assert len(events) == 6
    print('native', sys.argv[3], flush=True)
    if sys.argv[1] == 'all':
        print('compare GoalLifecycle', flush=True)
        verify_traces.compare('GoalLifecycle', sys.argv[3], events)


def score():
    rng = random.Random(757)
    order = []
    for rep in (1,2):
        cells = [(rep, case, mode, suite, state) for case in FIX for mode in ('retention','discovery')
                 for suite in (BASE,FULL) for state in (0,case)]
        rng.shuffle(cells)
        order.extend(cells)
    (WORK/'order.json').write_text(json.dumps(order))
    for rep, case, mode, suite, state in order:
        label = f'{suite}-{state}'
        name = label if case == 366 else f'{FULL}-{state}'
        root = WORK/name
        prefix = f's{rep}-{case}-{mode}-{label}'
        for unit in ([name,FULL+'-rustx-durable',FULL+'-rustx-types'] if case == 366 else [name]):
            ids = inventory(unit, root, case, mode, suite)
            binary = WORK/(unit+'.bin')
            if ids:
                command(root, prefix+'-'+unit.split('-',1)[1], [binary, '--exact', *ids, '--test-threads=1'])
            if case == 366 and mode == 'retention' and suite == FULL and unit == name:
                test, = [i for i in ids if i.endswith(GOAL)]
                trace(root, binary, test, prefix, rng)


if __name__ == '__main__':
    if len(sys.argv) == 1:
        score()
    else:
        replay()
