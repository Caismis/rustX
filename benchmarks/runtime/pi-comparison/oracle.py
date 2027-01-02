"""Independent work ledger for the Linux loopback experiment."""
from contextlib import contextmanager
import ctypes
import json
import os
import re
import struct
import time

MARKER = 'fixture-read-762cc'
TURN = re.compile(r'(?:question|answer)-[0-9]+\.')


def plan(turns, fault):
    """One provider dispatch per answer, one proposal, optionally one 503."""
    steps = [(0, 'answer'), (1, 'read')]
    if fault:
        steps.append((1, 'reject'))
    steps.extend((i, 'answer') for i in range(1, turns))
    return steps


def expected(turn):
    return [f'{role}-{i}.' for i in range(turn) for role in ('question', 'answer')]


def verify_messages(body, turn, action):
    """Compare the ordered useful input, ignoring host-specific reminders and envelopes."""
    messages = body['messages']
    actual = []
    calls, results = [], []
    for msg in messages:
        role = msg['role']
        content = msg.get('content') or ''
        texts = [content] if isinstance(content, str) else [b.get('text', '') for b in content]
        for text in texts:
            if TURN.search(text):
                assert TURN.fullmatch(text), (role, text[:100])
                assert role == ('user' if text.startswith('question') else 'assistant')
                actual.append(text)
        for call in msg.get('tool_calls', []):
            assert role == 'assistant' and actual == ['question-0.', 'answer-0.', 'question-1.']
            assert call['function']['name'] == 'read'
            assert json.loads(call['function']['arguments']) == {'path': 'note.txt'}
            calls.append(call['id'])
        if role == 'tool':
            assert calls == ['call_read'] and ''.join(texts) == MARKER
            results.append(msg['tool_call_id'])
    assert actual == expected(turn) + [f'question-{turn}.'], (turn, actual)
    assert calls == results == (['call_read'] if turn and action != 'read' else []), (calls, results)
    if action == 'read':
        assert any(t['function']['name'] == 'read' for t in body['tools'])
    return len(actual)


def visible_answer(snapshot, answer):
    """Check the fixture answer visible in live, transcript or newer canonical content."""
    def contains(message):
        return (message.get('role') == 'assistant'
                and any(block.get('text') == answer for block in message.get('content', [])))

    flight = (snapshot.get('attempt') or {}).get('in_flight') or {}
    if any(block.get('text') == answer for block in flight.get('blocks', [])):
        return True
    transcript = snapshot['transcript']
    if any(contains(entry['item'].get('message', {})) for entry in transcript.get('entries', [])):
        return True
    through = (transcript.get('source_cut') or {}).get('read', {}).get('transcript')
    if through is None:
        return False
    for descriptor in snapshot.get('message_descriptors', []):
        if (descriptor['role'] == 'assistant' and descriptor.get('identity')
                and int(descriptor.get('transcript_cursor') or 0) > int(through)
                and any(m.get('id') == descriptor['identity'] and contains(m)
                        for m in snapshot.get('messages', []))):
            return True
    return False


def verify_history(entries, turns, start=0):
    found = []
    for entry in entries:
        msg = entry['item'].get('message') or {}
        for block in msg.get('content', []):
            text = block.get('text', '')
            if TURN.search(text):
                assert msg['role'] == ('user' if text.startswith('question') else 'assistant')
                found.append(text)
    assert found == expected(turns)[2 * start:], (turns, start, found)


libc = ctypes.CDLL(None, use_errno=True)


def cpu_clock(pid):
    """High resolution per-process POSIX clock, all threads, no children."""
    clock = ctypes.c_int()
    error = libc.clock_getcpuclockid(pid, ctypes.byref(clock))
    if error:
        raise OSError(error, os.strerror(error))
    return lambda: time.clock_gettime_ns(clock.value) / 1e6


@contextmanager
def file_access(path):
    with watch_files([path]) as (fd, _):
        yield fd


@contextmanager
def watch_files(paths):
    """Observe open, access and close events on the fixture inode only."""
    fd = libc.inotify_init1(os.O_NONBLOCK | os.O_CLOEXEC)
    if fd < 0:
        raise OSError(ctypes.get_errno(), 'inotify_init1')
    try:
        watches = [libc.inotify_add_watch(fd, os.fsencode(path), 0x39) for path in paths]
        if min(watches) < 0:
            raise OSError(ctypes.get_errno(), 'inotify_add_watch')
        assert len(set(watches)) == len(watches)
        yield fd, watches
    finally:
        os.close(fd)


def access_events(fd):
    return [event for _, event in watch_events(fd)]


def watch_events(fd):
    # Identical adjacent inotify events can coalesce. Preserve the events and
    # distinguish separate fresh opens without assuming one close per open.
    events = []
    while True:
        try:
            buf = os.read(fd, 65536)
        except BlockingIOError:
            break
        for watch, mask, _, length in struct.iter_unpack('iIII', buf):
            assert not length and mask in (1, 16, 32), ('invalid inotify record', mask)
            events.append((watch, {1: 'access', 16: 'close', 32: 'open'}[mask]))
    return events


def validate(row):
    turns = row['turns']
    steps = plan(turns, row.get('fault', False))
    assert turns >= 19 and row['errors'] == 0
    assert row['requests'] == len(steps)
    for key in ('provider_ms', 'request_bytes'):
        assert len(row[key]) == len(steps)
    for key in ('turn_ms', 'to_provider_ms', 'settlement_tail_ms', 'admission_ms'):
        assert len(row[key]) == turns and min(row[key]) >= 0
    assert all(a <= b for a, b in zip(row['admission_ms'], row['turn_ms'], strict=True))
    assert min(row['request_bytes']) > 0 and min(row['provider_ms']) >= 0
    assert row['tool_reads'] == row['forks'] == row['session_reopens'] == 1
    assert row['history_entries'] == 32 and row['sqlite_bytes'] > 0
    if row.get('format') == 2:
        assert row['file_events'].count('access') == row['tool_reads']
        assert row['verified_turns'] == turns and row['loop_cpu_ms'] > 0
        assert row['sqlite_bytes'] == sum(row['sqlite_files'].values())
        assert row['statuses'] == [503 if action == 'reject' else 200 for _, action in steps]
        assert row['message_markers'] == [2*i + 1 for i, _ in steps]
        assert len(row['response_bytes']) == len(steps) and min(row['response_bytes']) > 0
        assert len(row['request_sha256']) == len(steps)
        assert row['tool_gap_ms'] >= 0
        assert row['wait_ms'] > 0 and row['turn_ms'][2] >= row['wait_ms']
        if row['fault']:
            assert row['retry_gap_ms'] >= 0
        else:
            assert row['retry_gap_ms'] is None


def schedule(meta):
    for run in range(meta['runs']):
        direction = -1 if run % 2 else 1
        for turns in meta['turns'][::direction]:
            for side in meta['sides'][::direction]:
                yield run, turns, side


def check_schedule(rows, meta):
    if [(r['run'], r['turns'], r['side']) for r in rows] != list(schedule(meta)):
        raise ValueError('missing, reordered or extra sample')
    for row in rows:
        if row['fault'] != meta['fault'] or row['format'] != meta['format']:
            raise ValueError('workload does not match metadata')
        validate(row)
