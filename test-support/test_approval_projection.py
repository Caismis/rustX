import unittest

from trace_cases import APPROVALS
from verify_traces import compare


class ApprovalProjection(unittest.TestCase):
    def test_diagnoses_missing_extra_and_malformed_histories(self):
        malformed = ['agent', [{}]]
        for count, history in enumerate(('alpha_first', 'beta_first', 'alpha_first', 'extra_history')):
            with self.subTest(count=count), self.assertRaisesRegex(
                ValueError, f'{APPROVALS}::{history} first unmatched prefix 1'
            ):
                compare('AgentLoop', APPROVALS, [malformed] * count)
