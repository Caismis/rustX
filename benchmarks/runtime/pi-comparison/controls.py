"""Reject damaged copies of real evidence and malformed model input."""
import argparse
from copy import deepcopy
import json
from pathlib import Path

from oracle import MARKER, verify_messages, visible_answer
from summarize import summarize


def reject(check, *args):
    try:
        check(*args)
    except (AssertionError, ValueError):
        return
    raise AssertionError(f'{check.__name__} accepted damaged evidence')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    if not __debug__:
        parser.error('enable Python assertions')
    meta = json.loads((args.directory / 'metadata.json').read_text())
    rows = [json.loads(line) for line in (args.directory / 'samples.jsonl').read_text().splitlines()]
    summarize(rows, meta)
    reject(summarize, rows[:-1], meta)
    reject(summarize, rows + [rows[0]], meta)
    for key, value in [
        ('errors', 1), ('requests', rows[0]['requests'] + 1),
        ('statuses', [200] * (rows[0]['requests'] - 1)),
        ('message_markers', rows[0]['message_markers'][::-1]),
        ('file_events', rows[0]['file_events'] + ['open', 'access', 'close']),
        ('verified_turns', rows[0]['turns'] - 1),
    ]:
        reject(summarize, [rows[0] | {key: value}, *rows[1:]], meta)

    call = dict(id='call_read', function=dict(name='read', arguments='{"path":"note.txt"}'))
    valid = [
        dict(role='user', content='question-0.'),
        dict(role='assistant', content='answer-0.'),
        dict(role='user', content='question-1.'),
        dict(role='assistant', tool_calls=[call]),
        dict(role='tool', content=MARKER, tool_call_id='call_read'),
    ]
    verify_messages(dict(messages=valid), 1, 'answer')
    for index, change in [(0, dict(role='assistant')), (1, dict(content='answer-2.')),
                          (4, dict(content='wrong file')), (4, dict(tool_call_id='stale'))]:
        bad = deepcopy(valid)
        bad[index].update(change)
        reject(verify_messages, dict(messages=bad), 1, 'answer')
    reject(verify_messages, dict(messages=valid + valid[-2:]), 1, 'answer')
    message = dict(id='reply', role='assistant', content=[dict(text='answer-1.')])
    descriptor = dict(role='assistant', identity='reply', transcript_cursor='11')
    snapshot = dict(messages=[message], message_descriptors=[descriptor],
                    transcript=dict(source_cut=dict(read=dict(transcript='9'))))
    assert visible_answer(snapshot, 'answer-1.')
    assert not visible_answer(snapshot, 'answer-2.')
    assert not visible_answer(snapshot | dict(messages=[]), 'answer-1.')
    descriptor['transcript_cursor'] = '9'
    assert not visible_answer(snapshot, 'answer-1.')
    snapshot['transcript']['entries'] = [dict(item=dict(message=message))]
    assert visible_answer(snapshot, 'answer-1.')
    assert visible_answer(dict(attempt=dict(in_flight=dict(blocks=message['content']))), 'answer-1.')
    print('Passed positive and negative controls')


if __name__ == '__main__':
    main()
