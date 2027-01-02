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

    def test_observer_applies_session_delta_and_rejects_gaps(self):
        from fanout import rpc
        base = {
            'cursor': '1',
            'read_cut': {'conversation_id': 'c', 'through': '1', 'domain_revisions': {}, 'collection_cuts': {}},
            'collections': [{'domain': 'messages', 'revision': '1', 'total': '1', 'loaded': '1', 'next_offset': None}],
            'content': [],
            'snapshot': {
                'messages': [{'id': 'm1', 'role': 'user', 'content': [{'type': 'text', 'text': 'question-0.'}]}],
                'message_descriptors': [{
                    'identity': 'm1', 'transcript_cursor': '1', 'role': 'user', 'content': [
                        {'source_path': None, 'path': ['message', 'content', '0', 'text'], 'content_ref': {'id': 1}, 'deferred': False},
                    ],
                }],
                'transcript': {
                    'entries': [{'cursor': '1', 'item': {'type': 'message', 'message': {'id': 'm1', 'role': 'user', 'content': [{'type': 'text', 'text': 'question-0.'}]}}}],
                    'content': [{'source_path': None, 'path': ['entries', '0', 'item', 'message', 'content', '0', 'text'], 'content_ref': {'id': 1}, 'deferred': False}],
                },
                'attempt': {'attempt_id': 'att-1', 'phase': {'type': 'running'}, 'turn': 0, 'in_flight': {'blocks': [{'type': 'text', 'block_index': 0, 'text': 'ans'}]}},
            },
        }
        a_msg = {'id': 'a1', 'role': 'assistant', 'content': [{'type': 'text', 'text': 'answer-0.'}]}
        delta = {
            'base_cursor': '1',
            'cursor': '2',
            'collections': {'type': 'patch', 'upsert': [{'domain': 'messages', 'revision': '2', 'total': '2'}]},
            'snapshot': {
                'message_descriptors': {'type': 'shift', 'drop': 0, 'append': [{
                    'identity': 'a1', 'transcript_cursor': '2', 'role': 'assistant', 'content': [
                        {'source_path': None, 'path': ['message', 'content', '0', 'text'], 'content_ref': {'id': 2}, 'deferred': False},
                    ],
                }]},
                'transcript': {
                    'entries': {'type': 'shift', 'drop': 0, 'append': [{'cursor': '2', 'item': {'type': 'message', 'message': a_msg}}]},
                    'content': {'type': 'shift_from_descriptors', 'drop': 0, 'start': 1},
                },
                'messages': {'type': 'shift_from_transcript', 'drop': 0, 'take': 1},
                'attempt': {'type': 'patch', 'in_flight': {'type': 'patch', 'blocks': {'type': 'patch', 'keep': 1, 'updates': [
                    {'index': 0, 'patch': {'type': 'text_append', 'block_index': 0, 'append': 'wer-0.'}},
                ]}}},
            },
        }
        next_view = rpc.apply_view_delta(base, delta)
        self.assertEqual(next_view['cursor'], '2')
        self.assertEqual(next_view['collections'][0]['total'], '2')
        self.assertEqual(next_view['snapshot']['messages'][1]['id'], 'a1')
        self.assertEqual(next_view['snapshot']['transcript']['content'][1]['path'][1], '1')
        self.assertEqual(next_view['snapshot']['attempt']['in_flight']['blocks'][0]['text'], 'answer-0.')
        with self.assertRaises(rpc.ObservationFailure):
            rpc.apply_view_delta(base, {'base_cursor': '2', 'cursor': '3'})
