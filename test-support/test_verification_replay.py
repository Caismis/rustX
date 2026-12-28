import json
import sys
import unittest
from pathlib import Path

from verification_replay import BASE, HEAD, MERGE, costs, replay

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / '.github/scripts'))
import verification


class VerificationReplayTest(unittest.TestCase):
    def test_overlapping_jobs_and_skips(self):
        run = {'created_at': '2026-12-03T08:00:00Z', 'updated_at': '2026-12-03T08:02:00Z'}
        jobs = [{'started_at': '2026-12-03T08:00:30Z', 'completed_at': run['updated_at'],
                 'conclusion': result} for result in ('success', 'failure', 'skipped')]
        self.assertEqual(costs(run, jobs), (120, 3))

    def test_fast_comparison_and_required_evidence(self):
        changes = [{'path': path, 'status': 'modified'} for path in (
            'web-console/src/presentation/agent/toolCss.ts',
            'web-console/test/e2e/ui-continuity.spec.ts',
        )]
        selected = ['browser-prepare', 'web-client', 'browser-shard', 'browser-report']
        plan = {
            'profile': 'fast', 'risk': 'low', 'surfaces': ['web'],
            'run': dict.fromkeys(selected, True),
            'browser': {'selection': 'fast', 'shards': [1, 2], 'presentation': True,
                        'specs': ['ui-continuity.spec.ts']},
        }
        needs = {job: {'result': 'success'} for job in ['plan', 'notifications', *selected]}
        needs['rust-fast'] = {'result': 'skipped'}
        tested = {'merge': MERGE, 'base': BASE, 'parents': [BASE, HEAD]}

        def run():
            log = f'  PLAN: {json.dumps(plan)}\n  NEEDS: {json.dumps(needs, indent=2)}\nmore output'
            return replay(verification, 'pull_request', changes, log, HEAD, tested)

        report = run()
        self.assertEqual(report['selected'], ['notifications', *selected])
        self.assertIn('formal-verification', report['excluded'])
        self.assertEqual(report['errors'], [])
        self.assertIn('superseded', report['stale'][0])
        self.assertEqual(report['missing'], ['browser-report: selected for FAST but missing'])
        needs['web-client']['result'] = 'failure'
        self.assertEqual(run()['errors'], ['web-client: selected for FAST but failure'])
        plan['run']['quality'] = True
        with self.assertRaises(ValueError):
            run()

    def test_full_schedule_failure(self):
        selected = verification.FULL_JOBS
        plan = {
            'profile': 'full', 'risk': 'high', 'run': dict.fromkeys(selected, True),
            'surfaces': ['dev', 'documentation', 'protocol', 'rust', 'tui', 'web'],
            'browser': {'selection': 'full', 'shards': [1, 2, 3, 4, 5, 6],
                        'presentation': False, 'specs': []},
        }
        needs = {job: {'result': 'success'} for job in ['plan', 'notifications', *selected]}
        failed = ['formal-verification', 'rust-contracts-shard', 'rust-contracts-report']
        for job in failed:
            needs[job]['result'] = 'failure'
        log = f'  PLAN: {json.dumps(plan)}\n  NEEDS: {json.dumps(needs)}'
        report = replay(verification, 'schedule', [], log)
        self.assertEqual(report['errors'], [f'{job}: selected for FULL but failure' for job in failed])
        self.assertEqual(set(report['excluded']), {'documentation-contracts', 'rust-platform-core',
                                                   'rust-platform-boundaries', 'desktop-macos'})


if __name__ == '__main__':
    unittest.main()
