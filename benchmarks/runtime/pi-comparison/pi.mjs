import assert from 'node:assert/strict';
import { statSync } from 'node:fs';
import { performance } from 'node:perf_hooks';

const [pi, side, count, base] = process.argv.slice(2);
const load = path => import(pi + '/' + path);
const { context } = await load('packages/durable/test/session-support.ts');
const { chatSetup, openChat, allEntries } = await load('packages/durable/test/chat-support.ts');
const { openNodeSqliteStorage } = await load('packages/durable/src/storage/sqlite/node.ts');
const { createProvider } = await load('packages/ai/dist/index.js');
const setup = chatSetup();
const roam = side === 'roam';
const worker = roam && await load('apps/roam/plugins/harness/test/world.ts');
const { ROOT_CONVERSATION_ID } = roam ? await load('apps/roam/src/api/v1/worker.ts') : {};
const mapper = roam && (await load('apps/roam/plugins/sessions/image-references.ts')).viewMapper();
const turns = Number(count);
const { openAICompletionsApi } = await load('packages/ai/dist/api/openai-completions.lazy.js');
const id = roam ? 'provider-1' : 'faux';
const baseUrl = base + '/v1';
const provider = createProvider({
    id, name: 'Benchmark', baseUrl,
    auth: { apiKey: { name: 'Fixture', resolve: async () => ({ auth: { apiKey: 'fixture' } }) } },
    models: [{
        id: roam ? 'm1' : 'faux-1', name: 'Benchmark', api: 'openai-completions', provider: id,
        baseUrl, reasoning: false, input: ['text'], contextWindow: 128000, maxTokens: 4096,
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    }],
    api: openAICompletionsApi(),
});
if (roam) worker.FAUX.provider = provider;
else setup.models.setProvider(provider);

const { NodeExecutionEnv } = await load('packages/durable/src/env/node.ts');
const { createCodingTools } = await load('packages/durable/src/tools/index.ts');
const cwd = process.cwd() + '/work';
const env = new NodeExecutionEnv({ cwd });
const tools = createCodingTools();
let files;
if (roam) {
    const { plugin, obj } = await load('apps/roam/src/api/v1/index.ts');
    files = plugin('test').thing('files', { version: 1, ticks: {}, input: obj({}) });
} else setup.registry.install(tools);

async function open(at) {
    if (!roam) return openChat(await openNodeSqliteStorage('session.sqlite'), setup, { env });
    const world = await worker.harnessWorld(context, {
        at, settings: { ...worker.SETTINGS, location: { machine: 'box', folder: cwd } },
        facets: [worker.partFacet('test.files', files, () => ({
            tools: [{ ...tools.tools.find(tool => tool.name === 'read'), direct: true }],
            env: () => env,
        }))],
        holding: worker.holdingOf({ [worker.ModelProviderKind.name]: [worker.PROVIDER], [files.name]: [] }),
    });
    const harness = await world.harness(context);
    const root = await harness.durable.conversation(ROOT_CONVERSATION_ID, context);
    return { world, harness, root };
}

const first = await open();
const turn_ms = [];
const admission_ms = [];
const started_ms = [];
const now = () => Number(process.hrtime.bigint()) / 1e6;
const before = process.cpuUsage();
for (let i = 0; i < turns; i++) {
    const text = 'question-' + i + '.';
    const start = now();
    let submission;
    if (roam) {
        const id = await first.harness.submit(undefined,
            { text, requestId: 'input-' + i, author: worker.SENDER }, context);
        admission_ms.push(now() - start);
        submission = await first.harness.durable.submission(id, context);
    } else {
        submission = await first.root.submit({ type: 'input', content: text }, context);
        admission_ms.push(now() - start);
    }
    const result = await submission.wait(context);
    await first.root.waitForIdle(context);
    turn_ms.push(now() - start);
    started_ms.push(start);
    assert.equal(result.status, 'done');
}
const cpu = process.cpuUsage(before);
const loop_cpu_ms = (cpu.user + cpu.system) / 1000;
if (roam) await first.world.stop(context);
else await first.harness.close(context);

let start = performance.now();
const second = await open(first.world?.path);
const reopen_ms = performance.now() - start;
start = performance.now();
const page = await second.root.entries({}, 32, undefined, context);
const entries = [...page.items].reverse();
const rows = roam ? mapper({ conversation: {}, entries, docs: {} }).entries : entries;
const history_ms = performance.now() - start;
function verify(items) {
    assert.equal(items.length, 32);
    for (let i = 0; i < 16; i++) {
        assert(JSON.stringify(items[i * 2]).includes('question-' + (turns - 16 + i) + '.'));
        assert(JSON.stringify(items[i * 2 + 1]).includes('answer-' + (turns - 16 + i) + '.'));
    }
}
verify(rows);
const db = roam ? second.world.path : 'session.sqlite';
const sqlite_files = {};
for (const suffix of ['', '-wal', '-shm']) {
    const stat = statSync(db + suffix, { throwIfNoEntry: false });
    if (stat) sqlite_files[db.split('/').at(-1) + suffix] = stat.size;
}
start = performance.now();
const fork = await second.root.fork(entries.at(-1).id, { ownership: { kind: 'ownerless' } }, context);
const fork_ms = performance.now() - start;
for (const conversation of [fork, second.root]) {
    const all = await allEntries(conversation);
    verify(all.slice(-32));
    const actual = [];
    for (const item of all) {
        for (const message of item.model ?? []) {
            const blocks = typeof message.content === 'string' ? [{ text: message.content }] : message.content ?? [];
            for (const block of blocks) {
                if (/^(question|answer)-[0-9]+\.$/.test(block.text)) {
                    actual.push([message.role, block.text]);
                }
            }
        }
    }
    const expected = Array.from({ length: turns }, (_, n) => [
        ['user', 'question-' + n + '.'], ['assistant', 'answer-' + n + '.'],
    ]).flat();
    assert.deepEqual(actual, expected);
}
if (roam) {
    await second.world.stop(context);
    await first.world.close(context);
} else await second.harness.close(context);
assert.deepEqual(setup.reports, []);

const { userCPUTime, systemCPUTime, maxRSS } = process.resourceUsage();
const processes = { node: { cpu_ms: (userCPUTime + systemCPUTime) / 1000, peak_kib: maxRSS } };
console.log(JSON.stringify({ turn_ms, admission_ms, started_ms, reopen_ms, history_ms, fork_ms,
    sqlite_files, processes, loop_cpu_ms, verified_turns: turns }));
