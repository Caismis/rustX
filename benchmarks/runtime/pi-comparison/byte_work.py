#!/usr/bin/env python3
"""Linux paired probes for baseline @109 and candidate @110 (or explicit path@version). See BYTE_WORK.md."""
import argparse
import io
import json
import random
import sys
import tempfile
import uuid
import zipfile
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from time import perf_counter

from run import configuration

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'test-support'))
from session_acceptance import Server, completed


class Client(Server):
    def call(self, method, **params):
        if method == 'initialize':
            params['protocol_version'] = self.version
        return super().call(method, **params)


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers['Content-Length']))
        self.server.calls.append((perf_counter(), body))
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        self.wfile.write(b'data: {"id":"chatcmpl-1","object":"chat.completion.chunk","created":1700000000,"model":"capacity-model","choices":[{"index":0,"delta":{"role":"assistant","content":"completed-1."},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')


def export(server, session, thread, prompt, t, finish):
    download = server.call('session/exportPrepare', session_id=session)['download']
    ready = perf_counter()
    conn = HTTPConnection('127.0.0.1', download['loopback_port'], timeout=30)
    conn.request('GET', download['path'])
    response = conn.getresponse()
    assert response.status == 200
    first = response.read(1)
    arrived = perf_counter()
    data = first + response.read()
    end = perf_counter()
    conn.close()
    if finish:
        finish()
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        assert archive.testzip() is None
        assert json.loads(archive.read('manifest.json'))
        messages = archive.read(f'sessions/{thread}/messages.jsonl')
        assert prompt.encode() in messages and b'completed-1.' in messages
        if finish:
            assert archive.read(f'sessions/{thread}/requests.jsonl')
    return dict(prepare_ms=(ready-t)*1000, first_byte_ms=(arrived-t)*1000,
               download_ms=(end-t)*1000, archive_bytes=len(data))


def sample(binary, version, operation, prompt, provider):
    provider.calls = []
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        configuration(root, f'http://127.0.0.1:{provider.server_port}')
        work = root / 'work'
        work.mkdir()
        client = Client(binary, root)
        client.version = version
        with client as server:
            created = server.call('thread/start', settings=dict(cwd=str(work)))
            thread = created['thread']['id']
            server.call('session/name', session_id=created['session']['id'], name='Benchmark')
            session = created['session']['id']
            target = server.resume(thread)
            node = dict(session_id=session, node_id=target.get('node_id'))
            proc = Path(f'/proc/{server.proc.pid}')

            def start():
                (proc / 'clear_refs').write_text('5')
                return perf_counter()

            def finish():
                status = (proc / 'status').read_text()
                row['peak_kib'] = int(status.split('VmHWM:')[1].split()[0])

            row = dict(operation=operation, version=version, input_bytes=len(prompt))
            t = start()
            server.call('turn/start', target=target if version == 108 else dict(**node, conversation_id=thread),
                        inputId='input-1', content=[dict(type='text', text=prompt)])
            ack = perf_counter()
            entries = completed(server, node, 1)
            end = perf_counter()
            finish()
            (received, body), = provider.calls
            assert prompt in json.dumps(json.loads(body)['messages'])
            assert len(entries) == 2
            if operation == 'input':
                row.update(ack_ms=(ack-t)*1000, provider_ms=(received-t)*1000,
                           history_ms=(end-t)*1000, request_bytes=len(body))
            elif operation == 'fork':
                response = entries[-1]['completed_response']
                params = dict(**node, side='after', surface_revision=response['surface_revision'],
                              boundary=response['closing_locator'])
                if version >= 109:
                    params.update(correlation=str(uuid.uuid4()), numbered_title=False)
                t = start()
                child = server.call('thread/fork', **params)['session']
                ack = perf_counter()
                address = dict(session_id=child['id'], node_id=child['active_node'])
                inherited = server.history(address)
                end = perf_counter()
                finish()
                assert child['id'] != session
                assert len(inherited) == 2 and 'completed-1.' in json.dumps(inherited)
                export(server, child['id'], child['active_conversation_id'], prompt, t, None)
                row.update(ack_ms=(ack-t)*1000, history_ms=(end-t)*1000)
            else:
                t = start()
                row.update(export(server, session, thread, prompt, t, finish))
            return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('baseline', type=str)
    parser.add_argument('candidate', type=str)
    parser.add_argument('--sizes', nargs='+', type=int, default=[4096, 65536])
    parser.add_argument('--pairs', type=int, default=2)
    args = parser.parse_args()
    if not __debug__ or min(*args.sizes, args.pairs) < 1:
        parser.error('Use positive sizes and pair count with assertions enabled')
    def parse_side(raw, default_version):
        path, _, version = raw.partition('@')
        parsed = int(version or default_version)
        assert parsed in (108, 109, 110), parsed
        return Path(path).resolve(), parsed
    builds = [parse_side(args.baseline, 109), parse_side(args.candidate, 110)]
    with ThreadingHTTPServer(('127.0.0.1', 0), Provider) as provider:
        Thread(target=provider.serve_forever, daemon=True).start()
        for size in args.sizes:
            words = 'river sky bird tree hill sand rock wind time star moon light'.split()
            prompt = ' '.join(random.Random(782).choices(words, k=size // 4 + 1))[:size-1] + '.'
            for op in ('input', 'fork', 'export'):
                for pair in range(args.pairs):
                    for binary, version in builds[::1 if pair % 2 == 0 else -1]:
                        print(json.dumps(dict(pair=pair, **sample(binary, version, op, prompt, provider))), flush=True)


if __name__ == '__main__':
    main()
