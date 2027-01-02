"""Fresh Linux loopback processes, one read and one answer per concurrent session."""
import argparse
import asyncio
from contextlib import ExitStack
import json
import os
from pathlib import Path
import tempfile
from time import perf_counter

from oracle import TURN, watch_events, cpu_clock, watch_files, schedule, visible_answer
from run import configuration, reply, rpc, sha256
from session_cost import environment, resources


def check_status(event):
    assert set(event) == {'threadId', 'revision', 'runtimeIncarnation', 'status'}
    status = event['status']
    assert status in ({'type': 'idle'}, {'type': 'notLoaded'},
                      {'type': 'active', 'activeFlags': []}), status
    assert not TURN.search(json.dumps(event))


class Costs(rpc.SessionCost):
    def __init__(self, path):
        super().__init__(path)
        self.active = set()
        self.idle = {}
        self.done = asyncio.Event()

    def status(self, connection, event, received):
        check_status(event)
        thread = (connection, event['threadId'])
        if not event['runtimeIncarnation']:
            return
        if event['status']['type'] == 'active':
            self.active.add(thread)
        elif event['status']['type'] == 'idle' and thread in self.active:
            self.idle.setdefault(thread, perf_counter())
            if len(self.idle) == self.count:
                self.done.set()


class Observer(rpc.Client):
    def notification(self, value, size):
        if value['method'] not in ('session/view', 'session/delta'):
            payload = json.dumps(value)
            assert not TURN.search(payload) and 'fixture-read-' not in payload
        super().notification(value, size)

    def _check_registration(self, params):
        thread = params['target']['conversation_id']
        assert thread in self.answers and thread in self.subscriptions
        registration = self.subscriptions[thread]
        assert registration['registration_id'] == params['registration_id']
        assert registration['target'] == params['target']

    def observe(self, params):
        self._check_registration(params)
        super().observe(params)

    def observe_delta(self, params):
        self._check_registration(params)
        super().observe_delta(params)

    def _record_view(self, thread, view):
        super()._record_view(thread, view)
        if visible_answer(view['snapshot'], self.answers[thread]):
            self.visible.setdefault(thread, perf_counter())


def dispatch(messages, counts):
    questions = TURN.findall(json.dumps(messages))
    assert len(questions) == 1 and questions[0].startswith('question-')
    i = int(questions[0][9:-1])
    assert counts[i] < 2
    assert messages[-1]['role'] == ('user' if not counts[i] else 'tool')
    if counts[i]:
        call, = messages[-2]['tool_calls']
        assert call['function']['name'] == 'read'
        assert json.loads(call['function']['arguments']) == {'path': f'note-{i}.txt'}
        assert messages[-1]['tool_call_id'] == call['id']
        assert messages[-1]['content'] == f'fixture-read-{i}.', (i, str(messages[-1]['content'])[:200])
    counts[i] += 1
    header, body = reply(2*i + counts[i], i, 'read' if counts[i] == 1 else 'answer')
    return header, body.replace(b'note.txt', f'note-{i}.txt'.encode())


async def workload(clients, process, work, n, detail, row, file_stack):
    cost = clients[0].cost
    cost.count = n * len(clients)
    answers, visible = {}, {}
    for client in clients:
        client.ordinary = asyncio.Semaphore(2)
        client.answers, client.visible = answers, visible
    notes = []

    async def attach(i):
        client = clients[i // 32]
        note = work / f'note-{i}.txt'
        note.write_text(f'fixture-read-{i}.')
        notes.append(note)
        created = await client.call('thread/start', {'settings': {'cwd': str(work)}})
        thread = created['thread']['id']
        target = (await client.call('thread/resume', {'threadId': thread}))['target']

        await client.call('session/name', {'session_id': target['session_id'], 'name': 'Benchmark'})
        if i < detail:
            client.answers[thread] = f'answer-{i}.'
            checkpoint = await client.call('session/checkpoint', {'target': target, 'trace_records': []})
            await client.call('session/subscribe', {'target': target, 'after_cursor': checkpoint['checkpoint']['cursor']})

        return thread, target

    targets = dict([await attach(i) for i in range(n)])
    assert len(targets) == n

    async def turn(i, thread):
        client = clients[i // 32]
        target = targets[thread]
        if rpc.PROTOCOL_VERSION >= 109:
            target = {k: target[k] for k in ('session_id', 'node_id', 'conversation_id')}
        starts[thread] = perf_counter()
        ack = await client.call('turn/start', {'target': target, 'inputId': f'input-{i}',
                                  'content': [{'type': 'text', 'text': f'question-{i}.'}]})
        if thread in client.answers:
            result = await client.wait_for_turn(thread, ack['turnId'], 'settled', 20)
            assert result['outcome']['type'] == 'completed', result['outcome']

    fd, watches = file_stack.enter_context(watch_files(notes))
    starts = {}
    cost.active.clear()
    cost.idle.clear()
    cost.done.clear()
    cost.notifications.clear()
    cost.deliveries.clear()
    cost.calls.clear()
    cpu = cpu_clock(process.pid)
    initial = cpu()
    start = perf_counter()
    async with asyncio.TaskGroup() as group:
        for i, thread in enumerate(targets):
            group.create_task(turn(i, thread))
        group.create_task(asyncio.wait_for(cost.done.wait(), 30))
    elapsed = perf_counter() - start
    row.update(cpu_ms_per_turn=(cpu()-initial)/n, turns_per_s=n/elapsed,
               peak_kib=resources(process.pid)['peak_kib'],
               status_ms=[1000*(max(cost.idle[c.path.stem, t] for c in clients)-starts[t]) for t in targets],
               visible_ms=[1000*(visible[t]-starts[t]) for t in targets if t in answers],
               notifications=dict(cost.notifications), methods=dict(cost.deliveries),
               rpc_in=sum(c['sent'] for c in cost.calls), rpc_out=sum(c['received'] for c in cost.calls))

    assert len(visible) == detail
    for i, target in enumerate(targets.values()):
        page = (await clients[i // 32].call('session/history', {'session_id': target['session_id'], 'node_id': None,
                      'limit': 32, 'at': {'type': 'latest'}}))['window']['page']
        messages = [e['item'].get('message') or {} for e in page['entries']]
        assert [(m['role'], b['text']) for m in messages for b in m.get('content', [])
                if TURN.search(b.get('text', ''))] == [('user', f'question-{i}.'), ('assistant', f'answer-{i}.')]
    row["notifications_through_history"] = dict(cost.notifications)
    events = watch_events(fd)
    row['reads'] = [events.count((watch, 'access')) for watch in watches]
    assert row['reads'] == [1]*n, row['reads']


async def sample(binary, root, n, detail, row, stack):
    row.update(counts=[0]*n, provider_in=0, provider_out=0, errors=[])

    ready = asyncio.Event()
    reads = asyncio.BoundedSemaphore(row['read_limit'])

    async def provider(reader, writer):
        try:
            headers = (await reader.readuntil(b'\r\n\r\n')).decode().lower()
            assert headers.startswith('post /v1/chat/completions ')
            payload = await reader.readexactly(int(headers.split('content-length: ')[1].split('\r')[0]))
            row['provider_in'] += len(payload)
            header, body = dispatch(json.loads(payload)['messages'], row['counts'])
            if all(row['counts']):
                ready.set()
            await asyncio.wait_for(ready.wait(), 15)
            if b"tool_calls" in body:
                await asyncio.wait_for(reads.acquire(), 15)
            else:
                reads.release()
            row['provider_out'] += len(body)
            writer.write(header + body)
            await writer.drain()
        except Exception as error:
            row['errors'].append(repr(error))
            writer.write(b'HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n')
        finally:
            writer.close()

    async with await asyncio.start_server(provider, '127.0.0.1', 0) as server:
        config, token = configuration(root, f'http://127.0.0.1:{server.sockets[0].getsockname()[1]}')
        work = root / 'work'
        work.mkdir()
        with (root / 'stderr').open('wb') as log:
            process = await asyncio.create_subprocess_exec(
                binary, 'app-server', '--listen', 'ws://127.0.0.1:0', '--config', config,
                '--runtime-root', root / 'r', '--token-file', token, '--local-session-root', work,
                cwd=root, env=os.environ | {'PATH': str(binary.parent)+os.pathsep+os.environ['PATH'],
                'TOKIO_WORKER_THREADS': '4', 'RUSTX_CAPACITY_KEY': 'fixture'}, stderr=asyncio.subprocess.PIPE)
            try:
                while line := await process.stderr.readline():
                    if line.startswith(b'rustx app-server listening '):
                        break
                assert line
                async def drain():
                    async for line in process.stderr:
                        log.write(line)
                reader = asyncio.create_task(drain())
                stack.callback(reader.cancel)
                cost = Costs(root/'cost')
                clients = []
                try:
                    for i in range((n + 31) // 32):
                        clients.append(await Observer.open(line.decode().split()[-1], root/f'rpc-{i}', cost))
                    await workload(clients, process, work, n, detail, row, stack)
                finally:
                    await asyncio.gather(*(c.close() for c in clients))
                assert row['counts'] == [2]*n and not row['errors']
            finally:
                if process.returncode is None:
                    process.kill()
                await process.wait()


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('binary', nargs=2, type=str)
    parser.add_argument('--pairs', type=int, default=2)
    parser.add_argument('--read-limit', type=int, default=8,
                        help='maximum concurrent read proposals across all sessions')
    parser.add_argument('--cases', nargs='+', default=['1/1','5/5','20/20','50/50','50/0','50/1'])
    args = parser.parse_args()
    if not __debug__ or args.pairs < 1:
        parser.error("use positive pairs and enable assertions")
    if not 1 <= args.read_limit <= 50:
        parser.error("read limit must be between 1 and 50")
    specs = []
    for side, raw in enumerate(args.binary):
        raw_path, _, raw_version = raw.partition('@')
        version = int(raw_version) if raw_version else 109 + side
        assert version in (108, 109, 110), version
        specs.append((Path(raw_path).resolve(), version))
    hashes = [sha256(path) for path, _ in specs]
    for pair, case, side in schedule(dict(runs=args.pairs, turns=args.cases, sides=[0,1])):
        n, detail = map(int, case.split('/'))
        assert 0 <= detail <= n <= 50 and n > 0
        binary, rpc.PROTOCOL_VERSION = specs[side]
        row = dict(pair=pair, read_limit=args.read_limit, case=case,
                   protocol=rpc.PROTOCOL_VERSION, sha256=hashes[side], host=environment())
        try:
            with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
                async with asyncio.timeout(180):
                    await sample(binary, Path(tmp), n, detail, row, stack)
            row['ok'] = True
        except Exception as error:
            row.update(ok=False, failure=repr(error))
            raise
        finally:
            print(json.dumps(row), flush=True)


if __name__ == '__main__':
    asyncio.run(main())
