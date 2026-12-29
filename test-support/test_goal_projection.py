import unittest
from copy import deepcopy

from verify_traces import goal


def observations():
    ref = {'id': 'goal-1', 'revision': 1}
    created = dict(reference=ref, phase='active', activation='armed', objective='deliver',
                   origin={'kind': 'runtime_control'}, blocked_reason=None, autonomous_round_budget=2,
                   autonomous_rounds_consumed=0, last_round_message_id=None)
    recovered = dict(created, reference=dict(ref, revision=2), autonomous_rounds_consumed=1,
                     last_round_message_id='message-1')
    paused = dict(recovered, reference=dict(ref, revision=3), phase='paused', activation='disarmed')
    events = [
        dict(type='goal', fact=dict(kind='written', change='create', previous=None, current=ref, phase='active')),
        dict(type='goal', fact=dict(kind='round_admitted', previous=ref, current=recovered['reference'],
                                    message_id='message-1', round=1)),
        dict(type='inbound_turn_adopted', message_ids=['message-1']),
        dict(type='attempt_started', attempt_id='attempt-1'),
        dict(type='turn_started'),
        dict(type='goal', fact=dict(kind='written', change='pause', previous=recovered['reference'],
                                    current=paused['reference'], phase='paused')),
        dict(type='attempt_cancelled', attempt_id='attempt-1', reason='user_requested'),
    ]
    journal = [dict(sequence=i, event=event) for i, event in enumerate(events, 1)]
    return [['created', created], ['goal_reload', [deepcopy(journal[:3]), recovered]],
            ['goal_reload', [journal, paused]]]


class GoalProjection(unittest.TestCase):
    def test_reload_boundaries(self):
        trace = observations()
        steps = list(goal(trace))
        self.assertEqual([step.split()[0] for step in steps],
                         ['Observe(1)', 'Commit(0,1)', 'Adopt', 'Crash', 'Reopen', 'Interrupt'])
        for end in range(len(trace)):
            with self.assertRaises(ValueError):
                list(goal(trace[:end]))

    def test_rejects_damaged_reloads(self):
        for index in (1, 2):
            for field, value in [('reference', {'id': 'other', 'revision': index + 1}),
                                 ('last_round_message_id', 'other'), ('autonomous_rounds_consumed', 0),
                                 ('activation', None), ('phase', None), ('objective', 'other')]:
                trace = observations()
                trace[index][1][1][field] = value
                with self.subTest(index=index, field=field), self.assertRaises(ValueError):
                    list(goal(trace))
            trace = observations()
            del trace[index][1][1]['origin']
            with self.assertRaises(ValueError):
                list(goal(trace))

    def test_rejects_conflicting_terminal_before_interrupt(self):
        for terminal in ('attempt_completed', 'attempt_failed'):
            trace = observations()
            trace[-1][1][0][4]['event'] = dict(type=terminal, attempt_id='attempt-1')
            with self.subTest(terminal=terminal), self.assertRaisesRegex(ValueError, terminal):
                list(goal(trace))

    def test_rejects_rewritten_reordered_or_incomplete_journal(self):
        for change in ('rewrite', 'reorder', 'truncate', 'foreign', 'early_cancel'):
            trace = observations()
            journal = trace[-1][1][0]
            if change == 'rewrite':
                journal[1]['event']['fact']['message_id'] = 'other'
            elif change == 'reorder':
                journal[-2], journal[-1] = journal[-1], journal[-2]
            elif change == 'truncate':
                journal.pop()
            elif change == 'foreign':
                journal[-1]['event']['attempt_id'] = 'other'
            else:
                journal[-2]['event'], journal[-1]['event'] = journal[-1]['event'], journal[-2]['event']
            with self.subTest(change=change), self.assertRaises(ValueError):
                list(goal(trace))
