import json
from pathlib import Path
import unittest

from fanout import Costs, Observer, dispatch


class FanoutTests(unittest.TestCase):
    def test_one_matching_read_per_question(self):
        counts = [0, 0]
        messages = [{'role': 'user', 'content': 'question-1.'}]
        _, data = dispatch(messages, counts)
        chunk = json.loads(data.splitlines()[0].removeprefix(b'data: '))
        messages.append(chunk['choices'][0]['delta'])
        messages.append({'role': 'tool', 'tool_call_id': 'call_read', 'content': 'fixture-read-0.'})
        with self.assertRaises(AssertionError):
            dispatch(messages, counts)
        messages[-1]['content'] = 'fixture-read-1.'
        self.assertIn(b'answer-1.', dispatch(messages, counts)[1])
        self.assertEqual(counts, [0, 2])
        with self.assertRaises(AssertionError):
            dispatch(messages, counts)

    def test_only_active_then_idle_counts(self):
        costs = Costs(Path('unused'))
        costs.count = 1
        event = dict(threadId='t', runtimeIncarnation='1', revision='2', status=dict(type='idle'))
        costs.status(None, event, 0)
        self.assertFalse(costs.done.is_set())
        costs.status(None, dict(event, status=dict(type='active', activeFlags=[])), 1)
        costs.status(None, event, 2)
        self.assertTrue(costs.done.is_set())
        with self.assertRaises(AssertionError):
            costs.status(None, dict(event, text='unexpected'), 3)

    def test_status_only_cannot_receive_body_or_view(self):
        client = object.__new__(Observer)
        client.answers = {}
        with self.assertRaises(AssertionError):
            client.observe({'target': {'conversation_id': 'unsubscribed'}})
        for text in ('answer-1.', 'question-1.', 'fixture-read-1.'):
            with self.assertRaises(AssertionError):
                client.notification(dict(method='session/summaryInvalidated', params=dict(text=text)), 100)

    def test_distinguish_file_reads(self):
        from tempfile import TemporaryDirectory
        from oracle import watch_events, watch_files
        with TemporaryDirectory() as root:
            files = [Path(root) / str(i) for i in range(50)]
            for path in files:
                path.write_text('read me')
            with watch_files(files) as (fd, watches):
                files[-1].read_text()
                events = watch_events(fd)
            self.assertEqual([w for w, event in events if event == 'access'], watches[-1:])
