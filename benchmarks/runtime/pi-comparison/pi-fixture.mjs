// Each sample runs in its own Node process with an empty working directory.
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { DatabaseSync, StatementSync } from 'node:sqlite';

const [pi, side, mode] = process.argv.slice(2);
const load = path => import(pi + '/' + path);
const roam = side === 'roam';
const connections = new Set();
const statements = new WeakMap();
const events = [];
const requests = [];
let measuring = false;

function taskWrites(sql, args) {
    if (!/^INSERT .*\btasks"?\s*\(/i.test(sql)) return {};
    const rows = roam ? [args] : JSON.parse(args[0]);
    return { tasks: rows.map(row => {
        const { kind, state } = JSON.parse(row[6]);
        return [kind, state.status, state.checkpoint?.phase].filter(Boolean).join('/');
    }) };
}

function wrap(type, name, fn) {
    if (process.env.OBS_TIMING) return;
    const original = type.prototype[name];
    type.prototype[name] = function (...args) {
        return fn(this, args, () => Reflect.apply(original, this, args));
    };
}
function log(db, method, sql, details = {}) {
    events.push({ db: db.location(), method, sql: sql.trim().replace(/\s+/g, ' '), ...details });
}
// Wrap execution, including hits in Chord's per-connection prepared statement cache.
wrap(DatabaseSync, 'prepare', (db, [sql], call) => {
    connections.add(db);
    const stmt = call();
    statements.set(stmt, db);
    if (measuring) log(db, 'prepare', sql);
    return stmt;
});
wrap(DatabaseSync, 'exec', (db, [sql], call) => {
    connections.add(db);
    if (measuring) log(db, 'exec', sql);
    return call();
});
wrap(DatabaseSync, 'close', (db, args, call) => {
    assert(!measuring);
    connections.delete(db);
    return call();
});
for (const method of ['all', 'get', 'run', 'iterate']) {
    wrap(StatementSync, method, (stmt, args, call) => {
        if (!measuring) return call();
        assert.notEqual(method, 'iterate');
        const before = stmt.stat('vmStep');
        const value = call();
        const steps = stmt.stat('vmStep') - before;
        const rows = method === 'get' ? Number(value !== undefined) :
            method === 'all' ? value.length : Number(value.changes);
        const result = process.env.OBS_TIER && method !== 'run' ? value : undefined;
        log(statements.get(stmt), method, stmt.sourceSQL, { steps, rows, result, ...(!process.env.OBS_TIER && taskWrites(stmt.sourceSQL, args)) });
        return value;
    });
}

const { context } = await load('packages/durable/test/session-support.ts');
const { chatSetup, openChat, allEntries } = await load('packages/durable/test/chat-support.ts');
const { tool } = await load('packages/durable/test/harness-support.ts');
const { NodeSqliteDatabase, openNodeSqliteStorage } = await load('packages/durable/src/storage/sqlite/node.ts');
const { fauxAssistantMessage, fauxToolCall } = await load('packages/ai/dist/index.js');
const { NodeExecutionEnv } = await load('packages/durable/src/env/node.ts');
const { createReadTool } = await load('packages/durable/src/tools/index.ts');
let transactions = 0;
wrap(NodeSqliteDatabase, 'transaction', (adapter, args, call) => {
    if (measuring) transactions++;
    return call();
});

const cwd = resolve('work');
const env = new NodeExecutionEnv({ cwd });
const registration = mode === 'read' ? createReadTool() : tool('probe');
const setup = chatSetup();
const tier = process.env.OBS_TIER;
const sessions = roam && tier && tier !== 'harness'
    ? await (await import('./watch/roam.mjs')).roamSetup({ load, context }) : undefined;
async function open() {
    if (!roam) {
        setup.registry.install({ name: 'test', tools: [registration] });
        return { ...await openChat(await openNodeSqliteStorage('session.sqlite'), setup, { env }),
            faux: setup.faux, path: resolve('session.sqlite') };
    }
    const worker = await load('apps/roam/plugins/harness/test/world.ts');
    const { ROOT_CONVERSATION_ID } = await load('apps/roam/src/api/v1/worker.ts');
    const { plugin, obj } = await load('apps/roam/src/api/v1/index.ts');
    const files = plugin('test').thing('files', { version: 1, ticks: {}, input: obj({}) });
    const world = await worker.harnessWorld(context, {
        settings: { ...worker.SETTINGS, location: { machine: 'box', folder: cwd } },
        ...(sessions && { session: sessions.session, server: sessions.server }),
        facets: [...(sessions ? [sessions.facet] : []), worker.partFacet('test.files', files, () => ({
            tools: [{ ...registration, direct: true }], env: () => env,
        }))],
        holding: worker.holdingOf({ [worker.ModelProviderKind.name]: [worker.PROVIDER], [files.name]: [] }),
    });
    const harness = await world.harness(context);
    const root = await harness.durable.conversation(ROOT_CONVERSATION_ID, context);
    return { worker, world, harness, root, faux: worker.FAUX, path: world.path };
}
const { root, harness, faux, path, worker, world } = await open();
async function turn(i) {
    const text = 'question ' + i;
    const steps = [fauxAssistantMessage('done')];
    if (i === 4 && (mode === 'probe' || mode === 'read')) {
        const args = mode === 'read' ? { path: 'note.txt' } : {};
        const call = fauxToolCall(mode, args, { id: 'call-probe' });
        steps.unshift(fauxAssistantMessage([call], { stopReason: 'toolUse' }));
    }
    faux.setResponses(steps.map(reply => input => {
        if (i === 4) requests.push(input.messages);
        return reply;
    }));
    const submission = roam
        ? await harness.durable.submission(await harness.submit(undefined,
            { text, requestId: 'human-' + i, author: worker.SENDER }, context), context)
        : await root.submit({ type: 'input', content: text }, context);
    const result = await submission.wait(context);
    await root.waitForIdle(context);
    assert.equal(result.status, 'done');
    assert.equal(faux.getPendingResponseCount(), 0);
}

function start() {
    assert(!measuring);
    events.length = 0;
    transactions = 0;
    measuring = true;
}
function stop() {
    assert(measuring);
    measuring = false;
}

async function close() {
    assert.deepEqual(setup.reports, []);
    assert.deepEqual(world?.errors ?? [], []);
    if (world) await world.close(context);
    else await harness.close(context);
    await sessions?.close();
}

export { connections, root, harness, faux, path, worker, world, load, context, sessions,
    tier, turn, start, stop, close, side, mode, requests, events, allEntries, transactions };
