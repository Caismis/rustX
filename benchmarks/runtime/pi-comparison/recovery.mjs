// Run with --conditions=source. Crash at provider entry, after Durable committed the phase.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const load = path => import(join(process.argv[2], 'packages', path));
const { context } = await load('durable/test/session-support.ts');
const { chatSetup, openChat } = await load('durable/test/chat-support.ts');
const { openNodeSqliteStorage } = await load('durable/src/storage/sqlite/node.ts');
const { fauxAssistantMessage } = await load('ai/dist/index.js');

async function observe(path, poll, cap, crashes) {
    const setup = chatSetup(poll ? { deferred: { pollAfterMs: 1 } } : {});
    setup.settings.stream = { deferred: poll };
    setup.settings.retry = { enabled: cap > 0, maxRetries: cap, baseDelayMs: 1 };
    setup.faux.setResponses([fauxAssistantMessage('done')]);
    const handles = [];
    let id;
    let calls = 0;
    for (let i = 0; i <= crashes; i++) {
        const entered = Promise.withResolvers();
        const models = new Proxy(setup.models, {
            get(target, key) {
                const fn = target[key];
                if (key !== (poll ? 'fetchDeferred' : 'streamSimple'))
                    return typeof fn === 'function' ? fn.bind(target) : fn;
                return (...args) => {
                    calls++;
                    if (poll) handles.push(structuredClone(args[1]));
                    if (i === crashes) return fn.apply(target, args);
                    entered.resolve();
                    const blocked = new Promise(() => {});
                    return poll ? blocked : { async *[Symbol.asyncIterator]() { await blocked; } };
                };
            },
        });
        const db = await openNodeSqliteStorage(path);
        const { harness, root } = await openChat(db, { ...setup, models });
        harness.resume();
        id ??= (await root.submit({ type: 'input', content: 'hi' }, context)).id;
        if (i < crashes) {
            await entered.promise;
            await db.close(context);
            continue;
        }
        const answer = await (await harness.submission(id, context)).wait(context);
        await harness.close(context);
        if (poll) {
            assert.equal(setup.faux.state.callCount, 1);
            assert.ok(handles[0]);
            for (const handle of handles) assert.deepEqual(handle, handles[0]);
        }
        const cancelled = setup.faux.state.cancelledDeferred.length;
        if (answer.status === 'done') {
            assert.equal(calls, crashes + 1);
            assert.equal(cancelled, 0);
            return poll ? 'Poll' : 'Retry';
        }
        assert.equal(answer.reason, 'interrupted');
        assert.equal(calls, crashes);
        assert.equal(cancelled, Number(poll));
        return poll ? 'CancelAndInterrupt' : 'Interrupt';
    }
}

const dir = await mkdtemp(join(tmpdir(), 'pi-recovery-'));
try {
    for (const poll of [false, true]) {
        for (const [cap, attempt] of [[0, 1], [1, 1], [1, 2]]) {
            const action = await observe(join(dir, `${poll}-${cap}-${attempt}`), poll, cap, attempt);
            console.log(attempt, cap, poll, action);
        }
    }
} finally {
    await rm(dir, { recursive: true });
}
