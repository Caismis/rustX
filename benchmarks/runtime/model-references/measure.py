# /// script
# requires-python = "==3.12.*"
# dependencies = ["tiktoken==0.12.0"]
# ///
"""Check captured exchanges and measure provider input, schemas and copied arguments."""
import argparse
import json
import re
from pathlib import Path

import tiktoken

ENCODING = tiktoken.get_encoding('o200k_base')


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(',', ':'))


def size(texts):
    return {'bytes': sum(len(text.encode()) for text in texts),
            'tokens': sum(len(ENCODING.encode_ordinary(text)) for text in texts)}


def check(record, candidate):
    assert not record['failures'] and not any(record['unscripted'].values()) and record['server_exit'] == 0
    assert record['settled'] and all(s['outcome']['type'] == 'completed' for s in record['settled'])
    assert len(record['step_states']) == len(record['requests']) and set(record['step_states']) == {'settled'}
    calls, results = {}, {}
    requests = [r for r in record['requests'] if r['actor'] != 'title']
    for r in requests:
        for msg in r['body']['messages']:
            for call in msg.get('tool_calls', []):
                calls.setdefault(call['id'], call['function'])
            if msg['role'] == 'tool':
                results.setdefault(msg['tool_call_id'], msg['content'])
    assert calls.keys() == results.keys(), (calls.keys(), results.keys())
    receipts = {}
    for key, text in results.items():
        if calls[key]['name'] == 'read':
            assert all(f'línea {i:05d} 漢字 🙂 payload' in text for i in range(3998, 4001))
            continue
        if calls[key]['name'] == 'codemode':
            header, separator, text = text.partition('\nOutput:\n')
            assert separator and 'Script completed\n' in header, (key, header[:160])
        receipt = json.JSONDecoder().raw_decode(text)[0]
        assert 'error' not in receipt, str(receipt)[:200]
        receipts[key] = receipt

    def parent(n):
        return receipts[f'call_parent_{n:02d}']

    def check_resume(first, observed, resumed):
        for field in ('agent_id', 'instance_id', 'child_conversation_id'):
            assert first[field] == observed[field] == resumed[field]
        for field in ('activation_id', 'native_activation_id'):
            assert first[field] == observed[field] != resumed[field]
        assert resumed['activation_started'] and resumed['status'] == 'completed'

    scenario = record['scenario']
    if scenario == 'agents':
        agent = parent(1)['agent_id']
        check_resume(parent(1), parent(2)['agents'][0], parent(3))
        assert parent(1)['status'] == 'completed' and parent(1)['message_id'] != parent(3)['message_id']
    elif scenario == 'jobs':
        job = parent(1)['job_id']
        assert job == parent(2)['jobs'][0]['id'] == parent(3)['job']['id'] == parent(4)['job']['id']
        assert parent(3)['timed_out'] and parent(4)['outcome'] == 'stopped'
        assert 'job ready' in parent(3)['output']
    elif scenario == 'spill':
        path = parent(1)['full_output_path']
        assert json.loads(calls['call_parent_02']['arguments'])['path'] == path
        assert parent(1)['truncated'] and 'línea 00001' in parent(1)['output']
    else:
        assert scenario == 'compaction' and record['labels'].count('summary') == 1
        agent = parent(1)['agent_id']
        stopped, resumed = parent(3), parent(7)
        assert agent != parent(2)['agent_id'] and parent(2)['status'] == 'completed'
        assert stopped['outcome'] == 'stopped'
        assert {row['agent_id'] for row in parent(4)['agents']} == {agent, parent(2)['agent_id']}
        job = receipts['call_worker_a_01']['job_id']
        assert [job] == stopped['background_job_ids']
        assert job == parent(5)['job']['id'] == parent(6)['job']['id']
        assert parent(5)['job']['owner_agent_id'] == agent and parent(6)['outcome'] == 'stopped'
        check_resume(parent(1), stopped, resumed)
    bodies = [compact(r['body']) for r in requests]
    if candidate:
        # Only the native identity fields in a task receipt carry UUIDs.
        bindings = {compact({key: row[key]})[1:-1]
                    for receipt in receipts.values()
                    for row in receipt.get('agents', [receipt]) if 'agent_id' in row
                    for key in ('instance_id', 'child_conversation_id', 'native_activation_id', 'message_id')
                    if key in row}
        for body in bodies:
            for binding in bindings:
                body = body.replace(compact(binding)[1:-1], '')
            leak = re.search(r'[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}|rustx-(?:bash|save)-', body)
            assert leak is None, (scenario, leak.group() if leak else None)
        for receipt in receipts.values():
            if path := receipt.get('full_output_path'):
                assert re.search(r'/rx-[a-f0-9]{16}/e-[a-f0-9]{16}\.output$', path), path
        if scenario in ('agents', 'compaction'):
            assert agent == ('explore_1' if scenario == 'agents' else 'general_purpose_1')
        if scenario in ('jobs', 'compaction'):
            assert job == '1000'
    return {'requests': len(bodies), 'input': size(bodies),
            'schemas': size([compact(r['body']['tools']) for r in requests if 'tools' in r['body']]),
            'generated_arguments': size([v['arguments'] for v in calls.values()]),
            'tool_output': size([r['output'] for r in receipts.values() if 'output' in r]),
            'tool_calls': [calls[k]['name'] for k in sorted(calls)]}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('capture', type=Path)
    parser.add_argument('--candidate', action='store_true')
    args = parser.parse_args()
    result = {}
    for name in ('agents', 'jobs', 'spill', 'compaction'):
        result[name] = check(json.loads((args.capture / name / 'capture.json').read_text()), args.candidate)
    print(json.dumps(result, indent=2))
