"""Cold session acceptance against an isolated local provider and workspace.

python3 -m pip install websockets
cargo build --workspace --bins --locked
python3 test-support/session_acceptance.py target/debug/rustx
"""
import asyncio
import base64
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
import tempfile
from threading import Thread
import time
import uuid
import zipfile

import websockets

ORIGINAL = 'append-one-7408'
EDIT = 'edited-7408'
QUESTION = 'Continue after the append?'
COMMAND = "printf 'effect-7408\\n' >> outcome.txt; cat outcome.txt"


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        self.server.requests.append(body)
        count = len(self.server.requests)
        if count <= 2:
            name, args = ('bash', dict(command=COMMAND)) if count == 1 else (
                'ask_user_question', dict(questions=[dict(
                    id='continue', header='Next', question=QUESTION, options=[
                        dict(label='Proceed', description='Complete this task'),
                        dict(label='Pause', description='Wait for instructions')])]))
            call = dict(index=0, id='call_' + name, type='function',
                        function=dict(name=name, arguments=json.dumps(args)))
            delta = dict(role='assistant', tool_calls=[call])
            finish = 'tool_calls'
        else:
            delta = dict(role='assistant', content=f'completed-{count}.')
            finish = 'stop'
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for value, reason in [(delta, None), ({}, finish)]:
            chunk = dict(id=f'chatcmpl-{count}', object='chat.completion.chunk', created=1700000000,
                         model='capacity-model', choices=[dict(index=0, delta=value, finish_reason=reason)])
            self.wfile.write(f'data: {json.dumps(chunk)}\n\n'.encode())
        self.wfile.write(b'data: [DONE]\n\n')


class Server:
    def __init__(self, binary, root, *, drain=False):
        self.drain = drain
        self.binary = binary
        self.root = root

    def __enter__(self):
        binary, root = self.binary, self.root
        self.proc = subprocess.Popen([
            binary, 'app-server', '--listen', 'stdio', '--config', root / 'rustx.toml',
            '--runtime-root', root / 'runtime', '--local-session-root', root / 'work'],
            cwd=root, env=os.environ | {'HOME': str(root), 'PATH': str(binary.parent) + os.pathsep + os.environ['PATH'],
                                        'RUSTX_CAPACITY_KEY': 'fixture'},
            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.queue = Queue()
        self.counter = 0
        self.pending = []
        Thread(target=self.read, daemon=True).start()

        try:
            self.call('initialize', protocol_version=110, client=dict(name='acceptance', version='1'),
                      presentation=dict(images=False, questionnaires=True, reviews=False))
            return self
        except BaseException:
            self.close()
            raise

    def read(self):
        for line in self.proc.stdout:
            self.queue.put(json.loads(line))
        self.queue.put(None)

    def close(self):
        if self.drain:
            self.proc.terminate()
        else:
            self.proc.kill()
        try:
            code = self.proc.wait(timeout=30)
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait()
            self.proc.stdin.close()
            self.proc.stdout.close()
        if self.drain and code != 0:
            raise RuntimeError(f"App Server exited with {code} during shutdown")

    def __exit__(self, *_):
        self.close()

    def send(self, **message):
        self.proc.stdin.write((json.dumps(dict(jsonrpc='2.0', **message)) + '\n').encode())
        self.proc.stdin.flush()

    def call(self, method, *, expected_error=None, **params):
        self.counter += 1
        identity = str(self.counter)
        self.send(id=identity, method=method, params=params)
        while True:
            msg = self.queue.get(timeout=30)
            assert msg, self.proc.poll()
            if msg.get('method') == 'item/interaction/request':
                self.pending.append(msg)
            elif 'method' not in msg and msg.get('id') == identity:
                if expected_error:
                    assert msg['error']['data']['kind'] == expected_error, msg
                    return msg['error']['data']
                assert 'error' not in msg, (method, msg)
                return msg['result']

    def resume(self, thread):
        return self.call('thread/resume', threadId=thread)['target']

    def checkpoint(self, target):
        return self.call('session/checkpoint', target=target, trace_records=[])['checkpoint']

    def history(self, address):
        return self.call('session/history', **address, at=dict(type='latest'), limit=32)['window']['page']['entries']


def wait(read, ready):
    end = time.monotonic() + 30
    while True:
        value = read()
        if ready(value):
            return value
        if time.monotonic() > end:
            raise AssertionError(str(value)[-1600:])
        time.sleep(.1)


def compare_trace(server, node, requests):
    page = server.call('session/traceHistory', **node, limit=32)['page']
    records = [r for r in page['records'] if r['kind'] == 'request']
    for record, body in zip(records, requests, strict=True):
        detail = server.call('session/traceHistoryDetail', **node, record_id=record['id'])['page']
        messages, = [c for c in detail['collections'] if c['domain'].endswith('.request.messages')]
        wire = [m for m in body['messages'] if m['role'] != 'system']
        assert len(wire) == int(messages['total'])
        for i, sent in enumerate(wire):
            chunk = server.call('session/traceValueRead', **node, cut=detail['read_cut'],
                                domain=messages['domain'], item_offset=i, path=[], offset=0,
                                max_bytes=65536)['chunk']
            assert not chunk.get('next_offset')
            saved = json.loads(base64.b64decode(chunk['bytes_base64']))
            assert saved['request_occurrence']['item_index'] == i
            provenance = saved['provenance']
            if '<user_uploaded_files>' in json.dumps(sent):
                assert provenance['type'] == 'derived' and provenance['transformations'] == ['upload_rendering']
            else:
                assert provenance['type'] == 'original'
            assert saved['role'] == sent['role'] and not saved['truncated']
            block, = saved['blocks']
            if sent['role'] == 'user':
                assert block['text']['text'] == sent['content'][0]['text']
            elif sent['role'] == 'assistant' and 'tool_calls' not in sent:
                assert block['text']['text'] == sent['content']
            elif sent['role'] == 'assistant':
                call, = sent['tool_calls']
                assert block['call_id'] == call['id']
                assert block['name'] == call['function']['name']
                assert block['arguments']['value'] == json.loads(call['function']['arguments'])
            else:
                assert sent['role'] == 'tool' and block['call_id'] == sent['tool_call_id']
                assert block['blocks'][0]['text']['text'] == sent['content']


def completed(server, node, count):
    return wait(lambda: server.history(node), lambda entries: any(
        row.get('completed_response') and f'completed-{count}.' in json.dumps(row)
        for row in entries))


async def upload(server, target):
    data = base64.b64decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR4nGP4DwABAQEAsTj2FAAAAABJRU5ErkJggg==')
    op = dict(target=target, operation_id=uuid.uuid4().hex)
    transfer = server.call('session/uploadPrepare', **op, files=[dict(name='pixel.png', size=len(data))])['transfer']
    url = f"ws://127.0.0.1:{transfer['loopback_port']}{transfer['path']}"
    async with websockets.connect(url, subprotocols=['rustx.session-upload.v1']) as socket:
        assert await asyncio.wait_for(socket.recv(), 10) == 'next'
        await socket.send(data)
        assert await asyncio.wait_for(socket.recv(), 10) == 'finish'
        await socket.send('finish')
        assert await asyncio.wait_for(socket.recv(), 10) == 'settled'
    file, = server.call('session/uploadStatus', **op)['outcome']['files']
    return file, data


def scenario(binary, root, requests):
    work = root / 'work'
    work.mkdir()
    effect = work / 'outcome.txt'
    for step in range(3):
        with Server(binary, root) as server:
            if step == 0:
                created = server.call('thread/start', settings=dict(cwd=str(work)))
                session = created['session']['id']
                thread = created['thread']['id']
                server.call('session/name', session_id=session, name='Acceptance')
            target = server.resume(thread)
            if step == 0:
                source = dict(session_id=session, node_id=target['node_id'])
                file, data = asyncio.run(upload(server, target))
                submitted = dict(target=dict(**source, conversation_id=thread), inputId='original-7408')
                content = [dict(type='text', text=ORIGINAL), dict(type='upload', **file['receipt'])]
                server.send(id='lost-input-ack', method='turn/start', params=dict(**submitted, content=content))
            cp = wait(lambda: server.checkpoint(target),
                      lambda cp: cp['snapshot'].get('pending_interactions'))
            item, = cp['snapshot']['pending_interactions']
            assert item['kind'] == 'questionnaire' and QUESTION in json.dumps(item['body'])
            if step == 0:
                original = item
                ack = server.call('inbound/submissionLookup', **submitted)['acceptance']
                assert ack['message_id'] and ack['inbound_sequence']
            else:
                assert server.call('inbound/submissionLookup', **submitted)['acceptance'] == ack
            assert item['interaction'] == original['interaction']
            assert item['request_id'] == original['request_id']
            assert effect.read_text() == 'effect-7408\n' and len(requests) == 2
            if step < 2:
                continue  # Kill the App Server at the live question on both passes.

            # Only a live server callback grants authority to answer.
            server.call('session/subscribe', target=target, after_cursor=cp['cursor'])
            wait(lambda: server.checkpoint(target), lambda _: bool(server.pending))
            callback, = server.pending
            assert callback['params']['interaction']['interaction'] == original['interaction']
            answer = dict(question_index=0, answer=dict(type='option', value=dict(option_index=0)))
            result = dict(type='questionnaire', response=dict(type='submitted', value=dict(answers=[answer])))
            server.send(id=callback['id'], result=result)
            server.send(id=callback['id'], result=result)
            history = completed(server, source, 3)
            assert sum(row['item']['type'] == 'interaction_settled' for row in history) == 1
            assert 'Proceed' in json.dumps(requests[2]['messages'])
    with Server(binary, root) as server:
        assert server.history(source) == history
        assert server.call('inbound/submissionLookup', **submitted)['acceptance'] == ack
        assert len(requests) == 3
    # Each writer opens the history directly after restart, without a sidebar
    # listing, a source attachment or a cached runtime incarnation.
    branches = []
    for count, edit in [(4, EDIT), (5, None)]:
        with Server(binary, root) as server:
            read = server.call('session/read', session_id=session, browse=True)
            assert read['session']['active_node'] == source['node_id'], read
            generation = read['idle_history_generation']
            correlation = f'branch-{count}'
            params = dict(target=dict(**source, conversation_id=thread),
                          boundary=dict(type='by_message_id', message_id=ack['message_id']),
                          correlation=correlation, replacement=edit)
            if edit:
                original_generation = generation
                server.call('session/name', session_id=session, name='Still editable')
            else:
                assert generation != original_generation
                wrong_node = dict(**node, conversation_id=thread)
                server.call('session/submitBranch', **dict(params, target=wrong_node),
                            ownership_generation=generation, expected_error='invalid_params')
                server.call('session/submitBranch', **params, ownership_generation=original_generation,
                            expected_error='operation_failed')
                missing = server.call('session/branchReceipt', session_id=session, correlation=correlation)
                assert missing['type'] == 'branch_receipt_missing'
                assert server.call('session/read', session_id=session, browse=True) == read
            branch = server.call('session/submitBranch', **params, ownership_generation=generation)
            node = dict(session_id=session, node_id=branch['session']['active_node'])
            attached = server.resume(branch['session']['active_conversation_id'])
            receipt = server.call('session/branchReceipt', session_id=session, correlation=correlation)
            assert receipt['message_id'] == branch['message_id']
            branches.append((node, completed(server, node, count)))
            if edit:
                server.call('session/switchNode', target=attached, node_id=source['node_id'])

    assert all(body["model"] == "capacity-model" for body in requests)
    assert len(requests) == 5 and effect.read_text() == 'effect-7408\n'
    effect.write_text('later contents')
    config = root / 'rustx.toml'
    config.write_text(config.read_text().replace('capacity-model', 'later-model'))
    versions = [(source, history), *branches]
    assert len({node['node_id'] for node, _ in versions}) == 3
    with Server(binary, root) as server:
        for (node, live), inputs, prompt in zip(versions, [requests[:3], requests[3:4], requests[4:]],
                                                [ORIGINAL, EDIT, ORIGINAL], strict=True):
            cold = server.history(node)
            assert cold == live
            users = [r['item']['message'] for r in cold if r['item'].get('message', {}).get('role') == 'user']
            assert len(users) == 1 and users[0]['content'][0]['text'] == prompt
            if node != source:
                assert len(cold) == 2 and 'effect-7408' not in json.dumps(cold)
            compare_trace(server, node, inputs)
        node, retry = branches[-1]
        response = retry[-1]['completed_response']
        before = dict(**node, correlation=str(uuid.uuid4()), surface_revision=response['surface_revision'],
                      boundary=response['retry_locator'], side='before', numbered_title=False)
        receipt = dict(session_id=session, correlation=before['correlation'])
        assert server.call('session/forkReceipt', **receipt)['type'] == 'fork_receipt_missing'
        server.send(id='lost-fork-ack', method='thread/fork', params=before)
        draft = wait(lambda: server.call('session/forkReceipt', **receipt), lambda r: 'editor' in r)['editor']
    with Server(binary, root) as server:
        assert server.call('thread/fork', **before)['editor'] == draft
        server.call('thread/fork', **{**before, 'side': 'after'}, expected_error='operation_failed')
        server.call('session/forkReceipt', session_id=draft['session_id'], correlation=before['correlation'],
                    expected_error='operation_failed')
        server.call('session/name', session_id=session, name='计划（9）')
        after = dict(**node, correlation=str(uuid.uuid4()), surface_revision=response['surface_revision'],
                     boundary=response['closing_locator'], side='after', numbered_title=True)
        fork = server.call('thread/fork', **after)['session']
        assert fork['name'] == '计划（10）'
        server.call('thread/fork', **{**after, 'numbered_title': False}, expected_error='operation_failed')
        child = dict(session_id=fork['id'], node_id=fork['active_node'])
        assert child['session_id'] != session
        disposable = dict(after, correlation=str(uuid.uuid4()))
        next_fork = server.call('thread/fork', **disposable)['session']
        assert next_fork['name'] == '计划（11）'
        removed = next_fork['id']
        assert removed not in (session, child['session_id'], draft['session_id'])
        preview = server.call('session/deletePreview', session_id=removed)['result']['preview']
        assert server.call('session/delete', session_id=removed,
                           expected_target_revision=preview['target_revision'])['result']['status'] == 'deleted'
    with Server(binary, root) as server:
        for method, request in [('session/forkReceipt', dict(session_id=session, correlation=disposable['correlation'])),
                                ('thread/fork', disposable)]:
            error = server.call(method, **request, expected_error='unknown_session')
            assert error['session_id'] == removed, error
        assert server.call('session/forkReceipt', **receipt)['editor'] == draft
        assert server.call('thread/fork', **after)['session']['id'] == child['session_id']
        cursor = server.call('session/traceHistory', **child, limit=1)['page']['next_cursor']
        assert cursor
    with Server(binary, root) as server:
        assert server.call('session/traceHistory', **child, before=cursor, limit=1)['page']['records']
        preview = server.call('session/deletePreview', session_id=session)['result']['preview']
        deletion = server.call('session/delete', session_id=session,
                               expected_target_revision=preview['target_revision'])['result']
        assert deletion['status'] == 'deleted', deletion
    with Server(binary, root) as server:
        server.call('session/traceHistory', **child, before=cursor, limit=1, expected_error='operation_failed')
        assert server.call('session/forkReceipt', **receipt)['editor'] == draft
        assert server.call('thread/fork', **before)['editor'] == draft
        page = server.call('session/editorRead', locator=draft, block_index=0, offset=0, max_bytes=1000)['page']
        assert base64.b64decode(page['chunk']['data_base64']).decode() == ORIGINAL
        assert server.call('thread/fork', **after)['session']['id'] == child['session_id']
        preview = server.call('session/deletePreview', session_id=draft['session_id'])['result']['preview']
        deleted = server.call('session/delete', session_id=draft['session_id'],
                              expected_target_revision=preview['target_revision'])['result']
        assert deleted['status'] == 'deleted', deleted
        inherited = server.history(child)
        assert len(inherited) == 2 and ORIGINAL in json.dumps(inherited) and 'completed-5.' in json.dumps(inherited)
        attachment = dict(type='uploaded_file', **file['file'])
        assert inherited[0]['item']['message']['content'][1] == attachment
        assert Path(file['path']).read_bytes() == data
        assert len(requests) == 5
        conversation = fork['active_conversation_id']
        server.resume(conversation)
        server.call('turn/start', target=dict(**child, conversation_id=conversation),
                    inputId='continuation-7408', content=[dict(type='text', text='Continue here')])
        completed(server, child, 6)
    with Server(binary, root, drain=True) as server:
        for method, request in [('session/forkReceipt', receipt), ('thread/fork', before)]:
            error = server.call(method, **request, expected_error='unknown_session')
            assert error['session_id'] == draft['session_id'], error
        assert len(server.history(child)) == 4
        compare_trace(server, child, requests[-1:])
        assert file['path'] in json.dumps(requests[-1]['messages'], ensure_ascii=False)
        download = server.call('session/exportPrepare', session_id=child['session_id'])['download']
        conn = HTTPConnection('127.0.0.1', download['loopback_port'], timeout=30)
        conn.request('GET', download['path'])
        response = conn.getresponse()
        assert response.status == 200
        with zipfile.ZipFile(io.BytesIO(response.read())) as archive:
            prefix = f'sessions/{conversation}/'
            first = json.loads(archive.read(prefix + 'messages.jsonl').splitlines()[0])
            assert first == inherited[0]['item']['message']
            snapshot, = archive.read(prefix + 'requests.jsonl').splitlines()
            assert json.loads(snapshot)['invocation']['model'] == requests[-1]['model']
        conn.close()
        assert [m['content'] for m in requests[-1]['messages'] if m['role'] == 'assistant'] == ['completed-5.']
    assert len(requests) == 6 and effect.read_text() == 'later contents'
    print('PASS: one append, one answer, three cold histories, fork survived deletion, six traced requests')


def main():
    binary = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as temp, ThreadingHTTPServer(('127.0.0.1', 0), Model) as http:
        root = Path(temp)
        http.requests = []
        Thread(target=http.serve_forever, daemon=True).start()
        base = f'http://127.0.0.1:{http.server_port}'
        config = root / 'rustx.toml'
        config.write_text(f'''approval_mode = "full_access"
[agent.model]
model = "fixture/capacity"
[providers.fixture]
protocol = "openai_chat_completions"
base_url = "{base}/v1"
api_key = "$RUSTX_CAPACITY_KEY"
[models."fixture/capacity"]
provider = "fixture"
id = "capacity-model"
context_window = 128000
max_output_tokens = 4096
[models."fixture/capacity".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."fixture/capacity".compat]
chat_reasoning_replay = "omit"
''')
        scenario(binary, root, http.requests)


if __name__ == '__main__':
    main()
