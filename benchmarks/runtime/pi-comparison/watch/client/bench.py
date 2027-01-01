"""Run from repo root with OBS_MODE=text|read|history OBS_COUNT=0|1|4 python3 -B bench.py path/to/rustx."""
import asyncio
import json
import os
from pathlib import Path
import sys
import tempfile
from time import perf_counter_ns

from meter import Meter

WEB = Path.cwd() / 'web-console'
sys.path.insert(0, str(Path.cwd() / 'benchmarks/runtime/pi-comparison'))
from fanout import Costs, configuration, reply, rpc


async def run(binary, root, mode, count):
    tier = os.getenv('OBS_TIER', 'client')
    passive = tier in ('browse', 'restart')
    meter = Meter(root, os.getenv('OBS_SQL_EVIDENCE')) if os.getenv('OBS_SQL') == '1' else None

    def emit(row):
        if meter:
            meter.finish(row)
        print('PHASE ' + json.dumps(row), flush=True)

    warm = 32 if mode == 'history' else 4
    steps = [(i, 'answer') for i in range(warm)]
    if mode == 'read':
        steps.append((warm, 'read'))
    if mode != 'history' and (mode == 'read' or not passive):
        steps.append((warm, 'answer'))
        if not passive:
            steps.append((warm+1, 'answer'))
    served = []

    async def provider(reader, writer):
        try:
            headers = (await reader.readuntil(b'\r\n\r\n')).decode().lower()
            assert headers.startswith('post /v1/chat/completions ')
            data = await reader.readexactly(int(headers.split('content-length: ')[1].split('\r')[0]))
            messages = json.loads(data)['messages']
            turn, action = steps[len(served)]
            if messages[-1]['role'] == 'tool':
                assert mode == 'read' and served[-1] == (turn, 'read')
                assert messages[-1]['content'] == 'fixture-read.'
            else:
                assert messages[-1]['role'] == 'user' and f'question-{turn}.' in str(messages)
                assert not served or served[-1][1] == 'answer'
            served.append((turn, action))
            writer.writelines(reply(len(served), turn, action))
            await writer.drain()
        finally:
            writer.close()

    async with await asyncio.start_server(provider, '127.0.0.1', 0) as server:
        config, token = configuration(root, f'http://127.0.0.1:{server.sockets[0].getsockname()[1]}')
        work = root / 'work'
        work.mkdir()
        (work / 'note.txt').write_text('fixture-read.')
        cost = Costs(root / 'cost')
        cost.count = 1

        async def launch():
            process = await asyncio.create_subprocess_exec(
                binary, 'app-server', '--listen', 'ws://127.0.0.1:0', '--config', config,
                '--runtime-root', root / 'r', '--token-file', token, '--local-session-root', work,
                cwd=root, env=dict(HOME=str(root), PATH=str(binary.parent)+os.pathsep+os.environ['PATH'],
                                   TOKIO_WORKER_THREADS='4', RUSTX_CAPACITY_KEY='fixture')
                                 | (dict(XDG_DATA_HOME=str(meter.path.parent)) if meter else {}),
                stderr=asyncio.subprocess.PIPE)
            try:
                while line := await process.stderr.readline():
                    if line.startswith(b'rustx app-server listening '):
                        break
                assert line
                endpoint = line.decode().split()[-1]
                sender = await rpc.Client.open(endpoint, root / 'sender', cost)
            except BaseException:
                if process.returncode is None:
                    process.kill()
                await process.wait()
                raise
            return process, asyncio.create_task(process.stderr.read()), endpoint, sender

        process, drain, endpoint, sender = await launch()
        node = None
        try:
            thread = (await sender.call('thread/start', {'settings': {'cwd': str(work)}}))['thread']['id']
            target = (await sender.call('thread/resume', {'threadId': thread}))['target']
            target = {key: target[key] for key in ('session_id', 'node_id', 'conversation_id')}
            await sender.call('session/name', {'session_id': target['session_id'], 'name': 'Benchmark'})

            async def submit(i):
                cost.active.clear()
                cost.idle.clear()
                cost.done.clear()
                ack = await sender.call('turn/start', {'target': target, 'inputId': f'input-{i}',
                                        'content': [{'type': 'text', 'text': f'question-{i}.'}]})
                try:
                    await asyncio.wait_for(cost.done.wait(), 15)
                except TimeoutError:
                    print(f'submission {i} timed out after provider actions {served}', file=sys.stderr)
                    raise
                assert served[-1] == (i, 'answer')
                return ack['turnId']

            async def check_tail():
                assert served == steps and not sender.subscriptions
                page = (await sender.call('session/history', {'session_id': target['session_id'], 'node_id': None,
                                          'limit': 8, 'at': {'type': 'latest'}}))['window']['page']
                messages = [entry['item'].get('message') or {} for entry in page['entries']]
                replies = [block.get('text') for m in messages if m.get('role') == 'assistant'
                           for block in m.get('content', []) if block.get('text')]
                last = steps[-1][0]
                assert replies[-2:] == [f'answer-{last-1}.', f'answer-{last}.']

            if meter and mode == "history" and not count:
                meter.begin()
            start = perf_counter_ns()
            for i in range(warm):
                await submit(i)
            if meter:
                meter.check_processes(process.pid)
            if mode == 'history' and not count:
                emit(dict(mode=mode, count=count, phase='warm', turns=warm,
                      elapsed_us=(perf_counter_ns()-start)//1000, notifications=0, bytes=0,
                      frames=0, views=0, publishes=0, entries=0, sizes=[]))
                await check_tail()
                return
            if passive and mode == 'read':
                await submit(warm)
            if tier == 'restart':
                await sender.close()
                process.kill()
                await process.wait()
                await drain
                process, drain, endpoint, sender = await launch()
            node = await asyncio.create_subprocess_exec(
                WEB / 'node_modules/.bin/jiti', Path(__file__).resolve().with_name('store.ts'),
                cwd=WEB, env=os.environ | dict(HOME=str(root), JITI_FS_CACHE='false'),
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE)
            node.stdin.write(json.dumps(dict(endpoint=endpoint, token=rpc.TOKEN, id=target['session_id'],
                                             warm=warm, mode=mode, tier=tier, count=count, meter=str(meter.path) if meter else None)).encode()+b'\n')
            while line := await node.stdout.readline():
                if line == b'BEGIN\n':
                    meter.begin()
                    node.stdin.write(b'null\n')
                elif line.startswith(b'PHASE '):
                    emit(json.loads(line[6:]))
                    if meter:
                        node.stdin.write(b'null\n')
                else:
                    turn_id = await submit(int(line))
                    node.stdin.write(json.dumps(turn_id).encode()+b'\n')
            assert await node.wait() == 0
            await check_tail()
        finally:
            if node and node.returncode is None:
                node.kill()
                await node.wait()
            if process.returncode is None:
                process.kill()
            await process.wait()
            if sender:
                await asyncio.gather(sender.close(), return_exceptions=True)
                diagnostic = await drain
                if sys.exc_info()[0] and diagnostic:
                    print(diagnostic[-4000:].decode(errors='replace'), file=sys.stderr)


async def main():
    mode, count = os.getenv('OBS_MODE', 'text'), int(os.getenv('OBS_COUNT', '1'))
    if not __debug__ or mode not in ('text', 'read', 'history') or count not in (0, 1, 4):
        raise ValueError('enable assertions and check OBS_MODE and OBS_COUNT')
    with tempfile.TemporaryDirectory() as tmp:
        async with asyncio.timeout(120):
            await run(Path(sys.argv[1]).resolve(), Path(tmp), mode, count)


if __name__ == '__main__':
    asyncio.run(main())
