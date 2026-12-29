import unittest

from verify_traces import transport


class TransportProjection(unittest.TestCase):
    def setUp(self):
        old, lost, live, control = [f'conn-{i:032x}' for i in range(4)]
        self.events = [
            ['reserve', 'Reserved'], ['pair', [old, lost, '1']], ['detach', lost],
            ['reserve', 'Detached'], ['pair', [live, control, '1']],
            ['close', [old, live]], ['dispatch', live], ['closing', control], ['confirm', control],
        ]

    def test_projects_repeated_dispatch_in_observed_order(self):
        self.events.insert(5, ['dispatch', self.events[4][1][0]])
        steps = list(transport(self.events))
        self.assertTrue(steps[5].startswith('Dispatch(Pair(2))'))
        self.assertTrue(steps[6].startswith('CloseData(Pair(1))'))
        self.assertEqual(steps[5], steps[7])

    def test_rejects_every_truncated_prefix(self):
        for end in range(len(self.events)):
            with self.subTest(end=end), self.assertRaises(ValueError):
                list(transport(self.events[:end]))

    def test_rejects_malformed_or_unrelated_evidence(self):
        old, lost, _ = self.events[1][1]
        live, control, _ = self.events[4][1]
        for event in (['pair', 'abc'], ['pair', ['fake', control, '1']],
                      ['pair', [live, lost, '1']], ['pair', [live, control, None]],
                      ['close', [live, live]], ['dispatch', old], ['confirm', live], ['fake', 1]):
            events = self.events.copy()
            index = next((i for i, (kind, _) in enumerate(events) if kind == event[0] and i >= 4), 4)
            events[index] = event
            with self.subTest(event=event), self.assertRaises(ValueError):
                list(transport(events))
