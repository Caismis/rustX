# /// script
# requires-python = "==3.12.*"
# dependencies = ["tiktoken==0.12.0", "websockets==15.0.1"]
# ///
"""Issue #670 model-reference evidence: real rustX App Server, scripted Fake Provider.

  uv run --script benchmarks/runtime/model-references/run.py \\
      --bin-dir /tmp/670-baseline/bin --output /tmp/670-baseline/run

Each scenario starts a fresh App Server and an in-process repository Fake
Provider (`AdaptiveScenario`). The scripted model never hard-codes a runtime
reference. It copies agent, job and path values out of the previous tool
result, as a model would, so the same script measures any revision.
"""
import argparse
import asyncio
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import signal
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(REPO / 'benchmarks/runtime'))
sys.path.insert(0, str(REPO / 'test-support/fake-provider/src'))
SPEC = importlib.util.spec_from_file_location('capacity', REPO / 'benchmarks/runtime/app-server-capacity.py')
CAPACITY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CAPACITY)

from fake_provider.control import ScenarioRun  # noqa: E402
from fake_provider.scenario import (  # noqa: E402
    OPENAI_CHAT_COMPLETIONS, AdaptiveScenario, Expect, Finish, Gate, Step, Stream, Text, ToolCall, Usage)
from fake_provider.server import ProviderServer  # noqa: E402

MODEL = 'model-references'
TITLE_MARKER = 'Write a concise title for the task described in the user text.'
SUMMARY_MARKER = 'Write the minimum handoff needed to continue the current user task.'
ACTOR = re.compile(r'\[\[actor:([a-z0-9-]+)\]\]')
REQUEST_BOUND = 200
QUIET_SECONDS = 2.0
# One spill fixture: 4,000 numbered lines mixing 1-, 2-, 3- and 4-byte UTF-8.
SPILL_COMMAND = ("for i in $(seq 1 4000); do printf 'línea %05d 漢字 🙂 payload\\n' \"$i\"; done")
JOB_COMMAND = "printf 'job ready\\n'; exec sleep 600"


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(',', ':'))


def text_of(content):
    if content is None:
        return ''
    if isinstance(content, str):
        return content
    return ''.join(block.get('text', '') for block in content if isinstance(block, dict))


def parse_result(content):
    """The leading JSON receipt of a tool result; runtime prose may follow it."""
    text = text_of(content)
    try:
        return json.JSONDecoder().raw_decode(text)[0]
    except json.JSONDecodeError:
        return None


# ---------------------------------------------------------------------------
# Scripted model
# ---------------------------------------------------------------------------

class Actor:
    """One conversation's script: turns of steps, advanced only by its own results.

    A request advances the current turn when it carries the result of this
    actor's pending call (inbound notices may follow that result). A user message carrying the next turn marker
    starts that turn. Anything else (an inbox wake, a late notice) gets `ack`.
    """

    def __init__(self, name, turns):
        self.name, self.turns = name, turns
        self.turn, self.step, self.pending, self.calls = -1, 0, None, 0
        self.unscripted = 0

    def respond(self, model, messages):
        answer = next((m for m in messages if self.pending and m.get('role') == 'tool'
                       and m.get('tool_call_id') == self.pending), None)
        model.answer = answer
        if answer:
            self.step += 1
        else:
            following = self.turns[self.turn + 1][0] if self.turn + 1 < len(self.turns) else False
            if following is None or following and any(
                    m.get('role') == 'user' and f'[[turn:{following}]]' in text_of(m.get('content'))
                    for m in messages):
                self.turn, self.step = self.turn + 1, 0
            else:
                self.unscripted += 1
                self.pending = None
                return Stream(Text('ack'), Finish(), Usage(16, 1)), False
        action = self.turns[self.turn][1][self.step](model, messages)
        if action[0] == 'call':
            _, name, arguments, *gates = action
            self.calls += 1
            self.pending = f'call_{self.name.replace("-", "_")}_{self.calls:02d}'
            chunks = [Gate(g) for g in gates]
            return Stream(*chunks, ToolCall(self.pending, name, compact(arguments)),
                          Finish('tool_calls'), Usage(16, 1)), bool(gates)
        _, text, *gates = action
        self.pending = None
        return Stream(*[Gate(g) for g in gates], Text(text), Finish(), Usage(16, 1)), bool(gates)


class ScriptedModel:
    """Routes each request to its actor or to the compaction summary."""

    def __init__(self, actors, gates=(), summary=None):
        self.actors = {actor.name: actor for actor in actors}
        self.gates = tuple(gates)
        self.summary = summary
        self.values = {}
        self.labels = []
        self.run = None
        self.answer = None

    def release(self, gate):
        asyncio.get_running_loop().call_soon(lambda: asyncio.ensure_future(self.run.release_gate(gate)))

    def result(self, messages):
        """The JSON tool result this request is answering."""
        value = parse_result(self.answer.get('content'))
        assert isinstance(value, dict), self.answer
        return value

    def select(self, requests):
        if len(requests) > REQUEST_BOUND:
            raise ValueError('request bound exceeded')
        request = requests[-1]
        expect = Expect(protocol=OPENAI_CHAT_COMPLETIONS, model=MODEL)
        if SUMMARY_MARKER in request.body_text:
            self.labels.append('summary')
            return Step(expect, Stream(Text(self.summary(self)), Finish(), Usage(16, 1))), False
        messages = request.json['messages']
        if not request.json.get('tools') and TITLE_MARKER in text_of(messages[0].get('content')):
            self.labels.append('title')
            return Step(expect, Stream(Text('Model reference evidence'), Finish(), Usage(16, 1))), False
        name = next((match[1] for m in messages if m.get('role') == 'user'
                     for match in [ACTOR.search(text_of(m.get('content')))] if match), None)
        if name not in self.actors:
            raise ValueError(f'request {request.index} has no scripted actor')
        self.labels.append(name)
        response, held = self.actors[name].respond(self, messages)
        return Step(expect, response, allow_disconnect=held), False


def call(name, arguments, *gates):
    return lambda model, messages: ('call', name, arguments(model, messages) if callable(arguments) else arguments, *gates)


def say(text, *gates, then=None):
    def action(model, messages):
        if then:
            then(model, messages)
        return ('text', text, *gates)
    return action


def keep(key, field, then):
    """Copy one field of the previous tool result, then perform `then`."""
    def action(model, messages):
        model.values[key] = field(model.result(messages))
        return then(model, messages)
    return action


# ---------------------------------------------------------------------------
# Scenarios
# ---------------------------------------------------------------------------

def agents_scenario():
    """(1) spawn -> list -> wait -> message (resume) -> wait."""
    parent = Actor('parent', [('agents-1', [
        call('subagent', {'agent': 'explore', 'description': 'Inspect settings latency',
                          'prompt': '[[actor:child]] Inspect the settings write path.'}),
        keep('agent', lambda r: r['agent_id'], call('list_agents', {})),
        lambda model, messages: (model.release('child-first'), call(
            'wait_agent', {'agent_id': model.values['agent'], 'timeout_seconds': 30})(model, messages))[1],
        call('send_message', lambda model, _: {'agent_id': model.values['agent'],
                                                'message': '[[turn:child-2]] Check Workflow toggles too.'}),
        call('wait_agent', lambda model, _: {'agent_id': model.values['agent'], 'timeout_seconds': 30}),
        say('Settings review complete.'),
    ])])
    child = Actor('child', [
        (None, [say('Settings writes go through one atomic rename.', 'child-first')]),
        ('child-2', [say('Workflow toggles use the same write path.')]),
    ])
    return ScriptedModel([parent, child], gates=['child-first'])


def jobs_scenario():
    """(2) background launch -> list -> output -> stop, then the completion notice."""
    parent = Actor('parent', [('jobs-1', [
        call('bash', {'command': JOB_COMMAND, 'description': 'Start fixture job', 'run_in_background': True}),
        call('job_list', {}),
        # Copy the listed id, not the receipt: jobs[].id must be a valid job_id.
        keep('job', lambda r: r['jobs'][0]['id'],
             call('job_output', lambda model, _: {'job_id': model.values['job'], 'wait': True, 'timeout_seconds': 1})),
        call('job_kill', lambda model, _: {'job_id': model.values['job'], 'reason': 'No longer needed'}),
        say('Job stopped.'),
    ])])
    return ScriptedModel([parent])


def spill_scenario():
    """(3) a long multibyte foreground spill receipt, then reading the advertised path."""
    parent = Actor('parent', [('spill-1', [
        call('bash', {'command': SPILL_COMMAND, 'description': 'Print multibyte fixture'}),
        keep('path', lambda r: r['full_output_path'],
             call('read', lambda model, _: {'path': model.values['path'], 'offset': 3998, 'limit': 3})),
        say('Read the spilled tail.'),
    ])])
    return ScriptedModel([parent])


def compaction_summary(model):
    a, b, job = model.values['a'], model.values['b'], model.values['job']
    return json.dumps({
        'goal': 'Finish the settings watcher review.',
        'constraints_and_preferences': [],
        'progress': {'done': [f'Agent {b} reported the Workflow toggles.'],
                     'in_progress': [f'Agent {a} was interrupted; its job {job} survived.'],
                     'blocked': []},
        'key_decisions': [],
        'next_steps': [f'Inspect and stop job {job}.', f'Resume agent {a} for its report.'],
        'critical_context': [],
    }, separators=(',', ':'))


def visible(model, messages, *keys):
    """After compaction the copied values must still be visible to the model."""
    body = compact(messages)
    for key in keys:
        assert compact(model.values[key])[1:-1] in body, (key, model.values[key])


def compaction_scenario():
    """(4) two same-profile children, interrupt with a surviving job, compaction, then follow-ups."""
    parent = Actor('parent', [
        ('compaction-1', [
            call('subagent', {'agent': 'explore', 'description': 'Settings watcher',
                              'prompt': '[[actor:worker-a]] Start the settings watcher job and keep watching.'}),
            keep('a', lambda r: r['agent_id'], call('subagent', {
                'agent': 'explore', 'description': 'Workflow toggles',
                'prompt': '[[actor:worker-b]] Summarize the Workflow toggles.'})),
            keep('b', lambda r: r['agent_id'],
                 call('wait_agent', lambda model, _: {'agent_id': model.values['b'], 'timeout_seconds': 30})),
            # Held until worker-a has started its job and parked its next request.
            call('interrupt_agent', lambda model, _: {'agent_id': model.values['a']}, 'a-parked'),
            keep('job', lambda r: r['background_job_ids'][0],
                 say('Paused the watcher.', then=lambda model, _: model.release('a-hold'))),
        ]),
        ('compaction-2', [
            lambda model, messages: (visible(model, messages, 'a', 'b', 'job'), ('call', 'list_agents', {}))[1],
            call('job_output', lambda model, _: {'job_id': model.values['job']}),
            call('job_kill', lambda model, _: {'job_id': model.values['job'], 'reason': 'No longer needed'}),
            call('send_message', lambda model, _: {'agent_id': model.values['a'],
                                                    'message': '[[turn:worker-a-2]] Report the watcher result.'}),
            call('wait_agent', lambda model, _: {'agent_id': model.values['a'], 'timeout_seconds': 30}),
            say('Watcher review complete.'),
        ]),
    ])
    worker_a = Actor('worker-a', [
        (None, [
            call('bash', {'command': JOB_COMMAND, 'description': 'Start watcher job', 'run_in_background': True}),
            say('unreachable', 'a-hold', then=lambda model, _: model.release('a-parked')),
        ]),
        ('worker-a-2', [say('The watcher saw no settings writes.')]),
    ])
    worker_b = Actor('worker-b', [(None, [say('Workflow toggles are stored per Session.')])])
    return ScriptedModel([parent, worker_a, worker_b], gates=['a-parked', 'a-hold'], summary=compaction_summary)


# Each scenario: scripted model factory and the driver plan of user turns and manual compactions.
SCENARIOS = {
    'agents': (agents_scenario, [
        ('turn', '[[actor:parent]] [[turn:agents-1]] Review the settings write path with one explore child.')]),
    'jobs': (jobs_scenario, [
        ('turn', '[[actor:parent]] [[turn:jobs-1]] Start the fixture job, inspect it, then stop it.')]),
    'spill': (spill_scenario, [
        ('turn', '[[actor:parent]] [[turn:spill-1]] Print the multibyte fixture and read its tail.')]),
    'compaction': (compaction_scenario, [
        ('turn', '[[actor:parent]] [[turn:compaction-1]] Start the watcher and toggle review children.\n'
                 + 'Resolved historical log entry.\n' * 120),
        ('compact',),
        ('turn', '[[actor:parent]] [[turn:compaction-2]] Continue the watcher review.')]),
}


# ---------------------------------------------------------------------------
# Product driver
# ---------------------------------------------------------------------------

def config(base):
    return f'''approval_mode = "full_access"
[agent]
agents = ["explore"]
[agent.tools]
codemode = "off"
builtin = {{read = "direct", bash = "direct"}}
derived = {{agents = "direct", jobs = "direct"}}
[agent.model]
model = "fixture/{MODEL}"
[providers.fixture]
protocol = "openai_chat_completions"
base_url = "{base}/v1"
api_key = "$RUSTX_CAPACITY_KEY"
[models."fixture/{MODEL}"]
provider = "fixture"
id = "{MODEL}"
context_window = 200000
max_output_tokens = 4096
[models."fixture/{MODEL}".capabilities]
input_modalities = ["text"]
output_modalities = ["text"]
[models."fixture/{MODEL}".compat]
chat_reasoning_replay = "omit"
[app_server]
max_resident_runtimes = 8
idle_grace_seconds = 1
shutdown_deadline_seconds = 30
'''


EXPLORE = '''description = "Read-only repository exploration."
instructions = "Answer the delegated task from the shared workspace."
[tools]
codemode = "off"
[tools.builtin]
read = "direct"
bash = "direct"
'''


class AppServer:
    def __init__(self, binary, out, workspace):
        self.binary, self.out, self.workspace = binary, out, workspace

    async def start(self):
        env = os.environ | {'RUSTX_CAPACITY_KEY': 'fixture', 'HOME': str(self.out / 'home')}
        (self.out / 'home').mkdir(exist_ok=True)
        argv = [str(self.binary), 'app-server', '--listen', 'ws://127.0.0.1:0',
                '--config', str(self.out / 'rustx.toml'), '--runtime-root', str(self.out / 'runtime'),
                '--token-file', str(self.out / 'token'), '--local-session-root', str(self.workspace)]
        self.process = await asyncio.create_subprocess_exec(
            *argv, cwd=self.out, env=env, stdout=asyncio.subprocess.DEVNULL,
            stderr=asyncio.subprocess.PIPE, start_new_session=True)
        self.log = (self.out / 'app-server.stderr').open('w')
        while True:
            raw = await asyncio.wait_for(self.process.stderr.readline(), 120)
            assert raw, 'server exited before readiness'
            line = raw.decode()
            self.log.write(line)
            if line.startswith('rustx app-server listening '):
                endpoint = line.strip().split()[-1]
                break

        async def drain():
            async for line in self.process.stderr:
                self.log.write(line.decode())
        self.draining = asyncio.create_task(drain())
        self.client = await CAPACITY.Client.open(endpoint, self.out / 'client.jsonl')

    async def stop(self):
        await self.client.close()
        self.process.send_signal(signal.SIGTERM)
        code = await asyncio.wait_for(self.process.wait(), 60)
        await self.draining
        self.log.close()
        return code


async def quiesce(run, client, thread, settled_turns):
    """Wait for the parent to be idle and the provider to see no new request."""
    while True:
        count = len(run.requests)
        await asyncio.sleep(QUIET_SECONDS)
        status = await client.call('thread/read', {'threadId': thread}, allow_unavailable=True)
        idle = status is not None and status['thread']['status']['type'] == 'idle'
        if idle and len(run.requests) == count and not any(
                state != 'settled' for state in run.step_states[:count] if state != 'failed'):
            return
        # Drain additional parent attempts (inbox wakes) so the queue stays bounded.
        while not client.settled[thread].empty():
            settled_turns.append(client.settled[thread].get_nowait())


async def scenario(binary, name, out):
    out.mkdir(parents=True)
    owner = tempfile.TemporaryDirectory(prefix='rustx-670-')
    workspace = Path(owner.name) / 'workspace'
    (workspace / '.agents/agents').mkdir(parents=True)
    (workspace / '.agents/agents/explore.toml').write_text(EXPLORE)
    factory, plan = SCENARIOS[name]
    model = factory()
    run = ScenarioRun(AdaptiveScenario(f'model_references_{name}', model.select, model.gates))
    model.run = run
    provider = ProviderServer(run)
    _, port = await provider.start('127.0.0.1', 0)
    serving = asyncio.create_task(provider.serve_until_shutdown())
    (out / 'rustx.toml').write_text(config(f'http://127.0.0.1:{port}'))
    (out / 'token').write_text(CAPACITY.TOKEN)
    (out / 'token').chmod(0o600)
    server = AppServer(binary, out, workspace)
    settled = []
    try:
        await server.start()
        client = server.client
        started = await client.call('thread/start', {'settings': {'cwd': str(workspace)}})
        thread = started['thread']['id']
        target = (await client.call('thread/resume', {'threadId': thread}))['target']
        checkpoint = await client.call('session/checkpoint', {'target': target, 'trace_records': []})
        await client.call('session/subscribe', {'target': target, 'after_cursor': checkpoint['checkpoint']['cursor']})
        for index, action in enumerate(plan):
            if action[0] == 'turn':
                await client.call('turn/start', {'target': target, 'inputId': f'{name}-{index}',
                                                 'content': [{'type': 'text', 'text': action[1]}]})
                settled.append(await asyncio.wait_for(client.settled[thread].get(), 120))
            else:
                summaries = model.labels.count('summary')
                await client.call('context/compact', {'target': target, 'request_id': f'{name}-{index}'})
                deadline = time.monotonic() + 120
                while model.labels.count('summary') == summaries:
                    assert time.monotonic() < deadline, 'manual compaction sent no summary request'
                    await asyncio.sleep(0.1)
            await asyncio.wait_for(quiesce(run, client, thread, settled), 45)
            print(name, action[0], model.labels, run.step_states, flush=True)
        code = await server.stop()
    finally:
        if getattr(server, 'process', None) and server.process.returncode is None:
            os.killpg(server.process.pid, signal.SIGKILL)
            await server.process.wait()
        for gate in model.gates:
            await run.release_gate(gate)
        run.shutdown_requested.set()
        await asyncio.wait_for(serving, 10)
    record = {
        'scenario': name, 'server_exit': code, 'failures': run.failures,
        'step_states': run.step_states, 'labels': model.labels,
        'unscripted': {a.name: a.unscripted for a in model.actors.values()},
        'settled': settled,
        'workspace': str(workspace), 'runtime': str(out / 'runtime'), 'home': str(out / 'home'),
        'requests': [{'index': r.index, 'actor': model.labels[r.index] if r.index < len(model.labels) else None,
                      'body': r.json} for r in run.requests],
    }
    (out / 'capture.json').write_text(json.dumps(record, indent=1, ensure_ascii=False) + '\n')
    owner.cleanup()
    return record


async def main(a):
    out = a.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    if a.protocol_version is not None:
        CAPACITY.PROTOCOL_VERSION = a.protocol_version
    binary = (a.bin_dir / 'rustx').resolve()
    identity = {
        'repo_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
        'binary': str(binary), 'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
        'protocol_version': CAPACITY.PROTOCOL_VERSION,
        'binary_version': subprocess.check_output([str(binary), '--version'], text=True).strip(),
        'harness_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        'python': sys.version.split()[0], 'platform': platform.platform(),
        'started': time.strftime('%Y-%m-%dT%H:%M:%S%z'),
    }
    (out / 'identity.json').write_text(json.dumps(identity, indent=2) + '\n')
    for name in a.scenarios:
        record = await scenario(binary, name, out / name)
        print(name, 'requests', len(record['requests']), 'failures', len(record['failures']), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--protocol-version', type=int, help='App Server version of an older baseline binary')
    parser.add_argument('--bin-dir', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--scenarios', nargs='+', choices=list(SCENARIOS), default=list(SCENARIOS))
    asyncio.run(main(parser.parse_args()))
