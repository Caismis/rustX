import unittest

from verify_traces import background


class BackgroundProjection(unittest.TestCase):
    def setUp(self):
        self.running = [('ownership', dict(type='background_execution_committed', execution_id='job')),
                        ('verdict', ('job', dict(type='success')))]
        self.receipt = dict(type='background_terminal_published', execution_id='job',
                            message_id='message', state='succeeded')
        self.failed = ('publication', ('job', False, None))
        self.retry = ('publication', ('job', True, self.receipt))

    def test_publication_follows_observed_attempts(self):
        for attempts, expected in [([('publication', ('job', False, self.receipt))], ['Publish']),
                                   ([self.failed, self.retry], ['Fail', 'Publish'])]:
            actions = [step.split()[0] for step in background(self.running + attempts)]
            self.assertEqual(actions, ['Commit', 'Finish', *expected])

    def test_rejects_missing_failure_or_inconsistent_settlement(self):
        for attempts in ([], [self.failed], [self.retry], [self.failed, self.failed],
                         [self.failed, ('abandoned', 'foreign')],
                         [self.failed, self.retry, ('abandoned', 'job')]):
            with self.subTest(attempts=attempts), self.assertRaises(ValueError):
                list(background(self.running + attempts))
        for field, value in [('state', 'cancelled'), ('execution_id', 'other'), ('message_id', '')]:
            receipt = {**self.receipt, field: value}
            with self.subTest(field=field), self.assertRaises(ValueError):
                list(background(self.running + [('publication', ('job', False, receipt))]))
