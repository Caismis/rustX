"""Alternate fresh processes. Each successful line represents a fully checked sample."""
import argparse
import uuid
import asyncio
import hashlib
import importlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from time import perf_counter

from oracle import (MARKER, access_events, check_schedule, cpu_clock, file_access,
                    plan, schedule, validate, verify_history, verify_messages, visible_answer)

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
rpc = importlib.import_module('app-server-capacity')
PI = 'd5c6ac060b2949b62a0ff274da7e27fb10ed0cbb'


class AnswerClient(rpc.Client):
    expected = None
    observed = None

    def observe(self, params):
        super().observe(params)
        if not self.expected or self.observed is not None:
            return
        registration = self.subscriptions.get(params['target']['conversation_id'])
        view = params['view']
        if (registration and registration['registration_id'] == params['registration_id']
                and registration['target'] == params['target']
                and registration['after_cursor'] == view['cursor']
                and visible_answer(view['snapshot'], self.expected)):
            self.observed = perf_counter() * 1000


def sha256(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def sqlite_sizes(root):
    suffixes = ('.sqlite', '.sqlite-wal', '.sqlite-shm', '.db', '.db-wal', '.db-shm')
    return {str(p.relative_to(root)): p.stat().st_size for p in root.rglob('*')
            if p.name.endswith(suffixes) and p.is_file()}


def reply(request, turn, action):
    if action == 'reject':
        body = b'{"error":{"type":"server_error","message":"temporary fixture outage"}}'
        return (b'HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\n'
                b'Connection: close\r\n\r\n', body)
    delta = {'role': 'assistant', 'content': f'answer-{turn}.'}
    reason = 'stop'
    if action == 'read':
        call = dict(index=0, id='call_read', type='function',
                    function=dict(name='read', arguments='{"path":"note.txt"}'))
        delta = {'role': 'assistant', 'tool_calls': [call]}
        reason = 'tool_calls'
    body = b''
    for delta, finish in [(delta, None), ({}, reason)]:
        chunk = dict(id=f'chatcmpl-{request}', object='chat.completion.chunk', created=1700000000,
                     model='capacity-model', choices=[dict(index=0, delta=delta, finish_reason=finish)])
        body += f'data: {json.dumps(chunk)}\n\n'.encode()
    return (b'HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n',
            body + b'data: [DONE]\n\n')


async def sample(binary, root, pi, name, turns, fault, ledger):
    workspace = root / 'work'
    workspace.mkdir()
    note = workspace / 'note.txt'
    note.write_text(MARKER)
    waits = []
    steps = plan(turns, fault)
    errors = []

    async def provider(reader, writer):
        try:
            headers = (await reader.readuntil(b'\r\n\r\n')).decode().lower()
            assert headers.startswith('post /v1/chat/completions ')
            size = int(headers.split('content-length: ')[1].split('\r')[0])
            payload = await reader.readexactly(size)
            request = len(ledger)
            entry = dict(arrival=perf_counter() * 1000, size=size,
                         sha256=hashlib.sha256(payload).hexdigest())
            ledger.append(entry)
            turn, action = steps[request]
            entry['markers'] = verify_messages(json.loads(payload), turn, action)
            if turn == 2:
                start = perf_counter()
                await asyncio.sleep(0.05)
                waits.append(1000 * (perf_counter() - start))
            headers, body = reply(request, turn, action)
            entry.update(response=len(body), status=503 if action == 'reject' else 200,
                         ready=perf_counter() * 1000)
            writer.write(headers + body)
            await writer.drain()
        except Exception as error:
            errors.append(repr(error))
            writer.write(b'HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n')
        finally:
            writer.close()

    server = await asyncio.start_server(provider, '127.0.0.1', 0)
    base = f'http://127.0.0.1:{server.sockets[0].getsockname()[1]}'
    with file_access(note) as fd:
        try:
            async with server:
                if binary:
                    path, _, version = binary.partition('@')
                    rpc.PROTOCOL_VERSION = int(version or 108)
                    assert rpc.PROTOCOL_VERSION in (108, 109)
                    data = await rustx(Path(path).resolve(), root, base, turns)
                else:
                    proc = await asyncio.create_subprocess_exec('node', '--conditions=source',
                        Path(__file__).resolve().with_name('pi.mjs'), pi.resolve(), name, str(turns), base,
                        cwd=root, env=os.environ | {'TMPDIR': str(root)}, stdout=asyncio.subprocess.PIPE)
                    try:
                        stdout, _ = await proc.communicate()
                    finally:
                        if proc.returncode is None:
                            proc.kill()
                            await proc.wait()
                    assert proc.returncode == 0, stdout
                    data = json.loads(stdout)
        finally:
            if errors:
                raise AssertionError(errors)
        events = access_events(fd)
    assert len(ledger) == len(steps) and len(waits) == 1
    starts = data.pop('started_ms')
    first = [ledger[0], ledger[1], *ledger[3 + fault:]]
    last = [ledger[0], *ledger[2 + fault:]]
    to_provider = [row['arrival'] - start for row, start in zip(first, starts, strict=True)]
    tail = [start + elapsed - row['ready'] for start, elapsed, row in zip(starts, data['turn_ms'], last, strict=True)]
    result = dict(**data, format=2, fault=fault, wait_ms=waits[0], errors=len(errors),
                  request_bytes=[r['size'] for r in ledger], response_bytes=[r['response'] for r in ledger],
                  statuses=[r['status'] for r in ledger], message_markers=[r['markers'] for r in ledger],
                  request_sha256=[r['sha256'] for r in ledger],
                  provider_ms=[r['ready'] - r['arrival'] for r in ledger],
                  tool_gap_ms=ledger[2]['arrival'] - ledger[1]['ready'],
                  retry_gap_ms=ledger[3]['arrival'] - ledger[2]['ready'] if fault else None,
                  to_provider_ms=to_provider, settlement_tail_ms=tail,
                  requests=len(ledger), turns=len(starts), tool_reads=events.count("access"), file_events=events, session_reopens=1,
                  history_entries=32, forks=1, sqlite_bytes=sum(data['sqlite_files'].values()))
    validate(result)
    return result


async def complete_history(client, session, turns):
    params = {'session_id': session, 'node_id': None, 'limit': 32}
    at = {'type': 'latest'}
    entries = []
    for _ in range(turns // 8 + 2):
        window = (await client.call('session/history', {**params, 'at': at}))['window']
        page = window['page']
        entries[:0] = page['entries']
        if not page.get('next_cursor'):
            verify_history(entries, turns)
            return
        at = {'type': 'older', 'cut': window['cut'], 'before': page['next_cursor']}
    raise AssertionError('unbounded history pagination')


def configuration(root, base):
    config = root / 'rustx.toml'
    config.write_text(f'''[agent.model]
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
    token = root / 'token'
    token.write_text(rpc.TOKEN)
    token.chmod(0o600)
    return config, token


async def rustx(binary, root, base, turns):
    config, token = configuration(root, base)
    workspace = root / 'work'
    timings = []
    starts = []
    admission = []
    processes = {}
    visible = []
    cost = rpc.SessionCost(root / 'rpc-cost.json')
    pings = []
    for phase in ['new', 'reopen']:
        process = await asyncio.create_subprocess_exec(
            binary, 'app-server', '--listen', 'ws://127.0.0.1:0', '--config', config,
            '--runtime-root', root / 'runtime', '--token-file', token, '--local-session-root', workspace,
            cwd=root, env=os.environ | {'PATH': str(binary.parent) + os.pathsep + os.environ['PATH'], 'RUSTX_CAPACITY_KEY': 'fixture'},
            stderr=asyncio.subprocess.PIPE)
        client = None
        try:
            while line := await process.stderr.readline():
                if line.startswith(b'rustx app-server listening '):
                    break
                print(line.decode(), file=sys.stderr)
            assert line
            client = await AnswerClient.open(line.decode().split()[-1], root / phase, cost)
            if phase == 'new':
                created = await client.call('thread/start', {'settings': {'cwd': str(workspace)}})
                session = created['session']['id']
                await client.call('session/name', {'session_id': session, 'name': 'Benchmark'})
                thread = created['thread']['id']
            start = perf_counter()
            target = (await client.call('thread/resume', {'threadId': thread}))['target']
            assert target['session_id'] == session and target['conversation_id'] == thread
            if phase == 'new':
                checkpoint = (await client.call('session/checkpoint', {'target': target, 'trace_records': []}))['checkpoint']
                await client.call('session/subscribe', {'target': target, 'after_cursor': checkpoint['cursor']})
                input_target = target if rpc.PROTOCOL_VERSION == 108 else {
                    key: target[key] for key in ('session_id', 'node_id', 'conversation_id')}
                for _ in range(5):
                    start = perf_counter()
                    pong = await client.ws.ping()
                    await asyncio.wait_for(pong, 5)
                    pings.append(1000 * (perf_counter() - start))
                cpu = cpu_clock(process.pid)
                initial_cpu = cpu()
                for i in range(turns):
                    client.expected = f'answer-{i}.'
                    client.observed = None
                    start = perf_counter()
                    ack = await client.call('turn/start', {'target': input_target, 'inputId': f'input-{i}',
                        'content': [{'type': 'text', 'text': f'question-{i}.'}]})
                    admission.append(1000 * (perf_counter() - start))
                    starts.append(start * 1000)
                    turn = await client.wait_for_turn(thread, ack["turnId"], "settled", 30)
                    timings.append(1000 * (perf_counter() - start))
                    visible.append(None if client.observed is None else client.observed - start * 1000)
                    assert turn['outcome']['type'] == 'completed', turn
                loop_cpu = cpu() - initial_cpu
            else:
                reopen = 1000 * (perf_counter() - start)
                params = {'session_id': session, 'node_id': None}
                start = perf_counter()
                page = (await client.call('session/history', {**params, 'at': {'type': 'latest'}, 'limit': 32}))['window']['page']
                history = 1000 * (perf_counter() - start)
                entries = page['entries']
                assert len(entries) == 32, len(entries)
                verify_history(entries, turns, turns - 16)
                sqlite_files = sqlite_sizes(root / 'runtime')
                last = max((e for e in entries if e.get('completed_response')), key=lambda e: int(e['cursor']))
                response = last['completed_response']
                start = perf_counter()
                child = await client.call('thread/fork', {**params, 'side': 'after',
                    **({'correlation': str(uuid.uuid4()), 'numbered_title': False} if rpc.PROTOCOL_VERSION >= 109 else {}),
                    'surface_revision': response['surface_revision'], 'boundary': response['closing_locator']})
                fork = 1000 * (perf_counter() - start)
                assert child['session']['id'] != session
                await complete_history(client, child['session']['id'], turns)
                await complete_history(client, session, turns)
            usage = importlib.import_module('session_cost').resources(process.pid)
            processes[phase] = {key: usage[key] for key in ('cpu_ms', 'peak_kib', 'write_bytes')}
        finally:
            try:
                if client:
                    await client.close()
            finally:
                if process.returncode is None:
                    process.terminate()
                try:
                    await asyncio.wait_for(process.wait(), 30)
                except TimeoutError:
                    process.kill()
                    await process.wait()
                    raise
    wire = dict(notification_bytes=cost.notifications['bytes'], frames=cost.notifications['frames'],
                request_bytes=sum(c['sent'] for c in cost.calls),
                response_bytes=sum(c['received'] for c in cost.calls), calls=len(cost.calls))
    return dict(turn_ms=timings, started_ms=starts, admission_ms=admission,
                reopen_ms=reopen, history_ms=history, fork_ms=fork,
                processes=processes, sqlite_files=sqlite_files, protocol=rpc.PROTOCOL_VERSION,
                rpc=wire, ping_ms=pings, loop_cpu_ms=loop_cpu, observed_output_ms=visible,
                verified_turns=turns)


async def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--side', action='append', default=[])
    parser.add_argument('--pi', type=Path)
    parser.add_argument('--runs', type=int, default=10)
    parser.add_argument('--turns', type=int, action='append', default=[])
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--fault', action='store_true', help='one HTTP 503 after the real tool result')
    parser.add_argument('--extend', action='store_true', help='increase total rounds of a complete campaign')
    args = parser.parse_args()
    sizes = args.turns or [32]
    if len(set(sizes)) != len(sizes) or not all(19 <= n <= 128 for n in sizes):
        parser.error('turn counts must be distinct and in 19..128')
    if not __debug__ or not (args.pi or args.side) or args.runs < 1:
        parser.error('enable assertions and provide a side and positive run count')
    args.out.mkdir(parents=True, exist_ok=True)
    sides = dict(s.split('=', 1) for s in args.side)
    if len(sides) != len(args.side) or {'durable', 'roam'}.intersection(sides):
        parser.error('choose unique side names other than durable and roam')
    files = [Path(__file__).with_name(n) for n in ('run.py', 'pi.mjs', 'oracle.py', 'summarize.py')]
    files.extend([Path(rpc.__file__), Path(rpc.__file__).with_name('session_cost.py'),
                  Path(rpc.__file__).with_name('turn_growth_oracle.py')])
    for binary in sides.values():
        path = Path(binary.partition('@')[0]).resolve()
        files.append(path)
        files.extend(path.with_name(name) for name in (
            'rustx-execution-client', 'rustx-code-mode-worker', 'bash-supervisor', 'interactive-supervisor'))
    if args.pi:
        revision = subprocess.check_output(['git', '-C', args.pi, 'rev-parse', 'HEAD'], text=True).strip()
        assert revision == PI
        subprocess.run(['git', '-C', args.pi, 'diff', '--quiet', 'HEAD'], check=True)
        files.extend([args.pi / 'package-lock.json', args.pi / 'packages/ai/dist/index.js',
                      args.pi / 'packages/ai/dist/api/openai-completions.lazy.js'])
        sides.update(durable=None, roam=None)
    metadata = dict(command=sys.argv, hashes={str(path.resolve()): sha256(path) for path in files},
                    python=sys.version, load=os.getloadavg(), cores=os.cpu_count(), platform=rpc.environment(),
                    sides=list(sides), runs=args.runs, turns=sizes, fault=args.fault, format=2)
    if args.pi:
        metadata.update(pi=PI, node=subprocess.check_output(['node', '--version'], text=True).strip())
    metadata['binaries'] = {k: v for k, v in sides.items() if v}
    description = args.out / 'metadata.json'
    samples = args.out / 'samples.jsonl'
    first = 0
    if args.extend:
        previous = json.loads(description.read_text())
        first = previous['runs']
        if args.runs <= first:
            parser.error('increase --runs when extending')
        for key in metadata.keys() - {'command', 'load', 'runs', 'platform'}:
            if metadata[key] != previous[key]:
                parser.error(f'cannot extend after changing {key}')
        check_schedule([json.loads(line) for line in samples.read_text().splitlines()], previous)
        metadata['previous'] = previous
    failed = 0
    with samples.open('a' if args.extend else 'x') as out:
        description.write_text(json.dumps(metadata, indent=2) + '\n')
        for i, turns, name in schedule(metadata):
            if i < first:
                continue
            binary = sides[name]
            ledger = []
            try:
                async with asyncio.timeout(120):
                    with tempfile.TemporaryDirectory(dir=args.out.resolve()) as tmp:
                        data = await sample(binary, Path(tmp), args.pi, name, turns, args.fault, ledger)
            except Exception as error:
                import traceback
                traceback.print_exc()
                failed += 1
                data = dict(errors=1, error=repr(error), turns=turns, fault=args.fault,
                            requests=len(ledger), ledger=ledger)
            print(json.dumps(dict(side=name, run=i, load=os.getloadavg(), **data)), file=out, flush=True)
    if failed:
        raise SystemExit(f'{failed} failed samples retained in {args.out}')


if __name__ == '__main__':
    asyncio.run(main())
