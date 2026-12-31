import unittest
from copy import deepcopy

from verify_traces import goal


def observations():
    history = []
    journal = []
    ref = {'id': 'goal-1', 'revision': 1}
    current = dict(ref, revision=2)
    snapshot = dict(reference=ref, phase='active', activation='armed', objective='deliver',
                    origin={'kind': 'runtime_control'}, blocked_reason=None, autonomous_round_budget=2,
                    autonomous_rounds_consumed=0, last_round_message_id=None)

    def observe(action, pending, event=None):
        if event:
            journal.append(dict(sequence=len(journal)+1, event=event))
        history.append(dict(action=action, journal=deepcopy(journal), goal=snapshot.copy(), pending=pending))

    observe('create', [], dict(type='goal', fact=dict(kind='written', change='create', previous=None,
                                                     current=ref, phase='active')))
    observe('rollback', [])
    snapshot.update(reference=current, autonomous_rounds_consumed=1, last_round_message_id='message-1')
    observe('admit', ['message-1'], dict(type='goal', fact=dict(kind='round_admitted', previous=ref,
                                                              current=current, message_id='message-1', round=1)))
    observe('retry', ['message-1'])
    observe('reopen', ['message-1'])
    snapshot.update(activation='disarmed')
    observe('disarm', ['message-1'], dict(type='goal', fact=dict(kind='written', change='disarm',
                                                               previous=current, current=current, phase='active')))
    observe('adopt', [], dict(type='inbound_turn_adopted', message_ids=['message-1']))
    observe('reopen', [])
    return history


class GoalProjection(unittest.TestCase):
    def test_reopen_pending_and_adopted(self):
        history = observations()
        self.assertEqual([step.split()[0] for step in goal(history[:5])],
                         ['Observe(1)', 'Commit(0,1)', 'Crash', 'Reopen'])
        self.assertEqual([step.split()[0] for step in goal(history)],
                         ['Observe(1)', 'Commit(0,1)', 'Crash', 'Reopen', 'Disarm', 'Adopt', 'Crash', 'Reopen'])

    def test_durable_state_must_survive_rollback_retry_and_reopen(self):
        for index in (1, 3, 4, 7):
            for field, value in [('pending', ['foreign']), ('journal', []), ('goal', {})]:
                history = observations()
                history[index][field] = value
                with self.subTest(index=index, field=field), self.assertRaises(ValueError):
                    list(goal(history))

    def test_rejects_broken_journal_and_foreign_identity(self):
        for change in ('rewrite', 'gap', 'truncate', 'reference', 'message', 'adoption'):
            history = observations()
            if change == 'rewrite':
                history[5]['journal'][0]['event']['fact']['phase'] = 'paused'
            elif change == 'gap':
                history[2]['journal'][-1]['sequence'] += 1
            elif change == 'truncate':
                history.pop()
            elif change == 'reference':
                history[2]['journal'][-1]['event']['fact']['previous'] = None
            elif change == 'message':
                history[2]['pending'] = ['foreign']
            else:
                history[6]['journal'][-1]['event']['message_ids'] = ['foreign']
            with self.subTest(change=change), self.assertRaises(ValueError):
                list(goal(history))
