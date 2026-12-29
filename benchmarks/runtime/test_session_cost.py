import asyncio
import json
from pathlib import Path
import runpy
import tempfile
import time
import unittest

from session_cost import SessionCost, summary


class SessionCostTest(unittest.TestCase):
    def test_first_failure_survives_abort_without_rpc_content(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'cost.json'
            cost = SessionCost(path)
            cost.phase = 'unchanged_pending_after_append'
            cost.call('conversation/checkpointPage', 'client', time.monotonic_ns(), 101, 73, {
                'message': 'private diagnostic', 'data': {'kind': 'read_cut_expired', 'id': 'private identifier'},
            })
            self.assertNotIn('private', path.read_text())
            failure, = json.loads(path.read_text())['calls']
            self.assertEqual(failure['phase'], cost.phase)
            self.assertEqual(failure['method'], 'conversation/checkpointPage')
            self.assertEqual(failure['failure'], 'read_cut_expired')

    def test_first_idle_matches_the_resuming_connection_and_incarnation_even_before_reply(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'cost.json'
            cost = SessionCost(path)
            cost.phase = 'reload'
            target = {'conversation_id': 'private', 'runtime_incarnation': '8'}
            idle = {'threadId': 'private', 'runtimeIncarnation': '8', 'status': {'type': 'idle'}}
            cost.status('viewer', idle, 3000)
            cost.status('owner', dict(idle, runtimeIncarnation='7'), 4000)
            cost.status('owner', dict(idle, status={'type': 'active'}), 5000)
            cost.status('owner', idle, 6000)
            cost.resumed('owner', target, 1000)
            cost.status('owner', idle, 9000)
            cost.resumed('owner', dict(target, runtime_incarnation='9'), 10000)
            cost.save()
            self.assertNotIn('private', path.read_text())
            self.assertEqual(json.loads(path.read_text())['resume_to_idle_us']['reload'],
                             {'n': 1, 'p50': 5, 'p95': 5, 'samples': [5], 'missing': 1})

    def test_later_turn_cannot_supply_a_missing_resume_notification(self):
        cost = SessionCost(None)
        cost.phase = 'initial_attach'
        target = {'conversation_id': 'A', 'runtime_incarnation': '1'}
        idle = {'threadId': 'A', 'runtimeIncarnation': '1', 'status': {'type': 'idle'}}
        cost.resumed('controller', target, 1000)
        cost.phase = 'seed'
        cost.status('controller', dict(idle, status={'type': 'active'}), 3000)
        cost.status('controller', idle, 9000)
        self.assertEqual(cost.status_latency()['initial_attach'],
                         {'n': 0, 'samples': [], 'missing': 1})

    def test_small_samples_use_observed_nearest_ranks(self):
        self.assertEqual(summary([]), {'n': 0})
        self.assertEqual(summary([8, 2, 6, 4]), {'n': 4, 'p50': 4, 'p95': 8})
        self.assertEqual(summary(range(1, 21)), {'n': 20, 'p50': 10, 'p95': 19})

    def test_interrupted_reads_record_no_private_payload_and_keep_deliveries(self):
        driver = runpy.run_path(str(Path(__file__).with_name('app-server-capacity.py')))

        class Socket:
            async def send(self, _request):
                pass

            async def __aiter__(self):
                yield json.dumps({'method': 'session/observationUnavailable',
                                  'params': {'message': 'private diagnostic'}})

        async def disconnected(path):
            cost = SessionCost(path / 'cost.json')
            cost.phase = 'initial_reads'
            for index in range(2):
                client = driver['Client'](Socket(), path / f'client-{index}.log', cost)
                with self.assertRaisesRegex(AssertionError, '^session/observationUnavailable$'):
                    await client.call('session/history', {})
                self.assertIsInstance(client.task.exception(), AssertionError)
                self.assertNotIn('private', cost.path.read_text())
            self.assertEqual(cost.deliveries['session/observationUnavailable'], 2)
            self.assertEqual([call['method'] for call in cost.calls], ['session/history'] * 2)
            self.assertEqual(cost.calls[0]['failure'], 'session/observationUnavailable')

        with tempfile.TemporaryDirectory() as directory:
            asyncio.run(disconnected(Path(directory)))
