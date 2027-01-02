import assert from 'node:assert/strict';
import { allEntries, close, context, events, faux, harness, load, mode, path, root,
    sessions, side, start, stop, tier, turn, world } from '../pi-fixture.mjs';
import { roamObservers } from './roam.mjs';
import { encoding } from './client/encoding.mjs';

const min = Number(process.env.OBS_WINDOW ?? 50);
assert([8, 50].includes(min));
const limit = min === 8 ? 32 : 100;
// The first four turns straddle Pi's system entry. Keep all four pairs.
let initial = mode !== 'history';
const windowSize = () => min === 8 && initial ? 9 : min;

function durableObservers() {
    const durable = world ? harness.durable : harness;
    const active = new Map();
    let notifications = 0;
    let older = 0;
    let rows = 0;
    return {
        async attach(index) {
            const slot = {};
            const publish = view => {
                notifications++;
                slot.view = view;
                if (index === 0) rows = view.entries.length;
            };
            const { value, detach } = await durable.observeConversation(root.id, {
                advance(call) {
                    assert.equal(call.kind, 'value');
                    publish(call.value);
                },
                end() { assert.fail('unexpected session close'); },
            }, context, { min: windowSize() });
            publish(value);
            slot.detach = detach;
            active.set(index, slot);
        },
        detach(index) {
            active.get(index).detach();
            active.delete(index);
        },
        async history(index) {
            const slot = active.get(index);
            const { entries } = slot.view;
            const before = slot.earlier ? slot.earlier[0].id - 1 : slot.view.before;
            assert(before < entries[0].id);
            const page = await root.entries({ maxEntryId: before, order: 'descending' }, limit, undefined, context);
            assert.equal(page.items[0].id, before);
            active.get(index).earlier = page.items.toReversed();
            older += page.items.length;
        },
        settled(index, i, kind) {
            const view = active.get(index).view;
            assert(!view.docs['pi.live']?.run && !view.docs['pi.live']?.runFailure);
            const messages = view.entries.flatMap(e => e.model ?? []);
            const user = messages.findLast(m => m.role === 'user');
            assert.equal(typeof user.content === 'string' ? user.content : user.content.at(-1).text, 'question ' + i);
            assert.equal(messages.at(-1).stopReason, 'stop');
            assert.equal(messages.at(-1).content[0].text, 'done');
            if (kind !== 'text') {
                const result = messages.at(-2);
                assert.equal(result.role, 'toolResult');
                assert.equal(result.toolCallId, 'call-probe');
                assert.equal(result.isError, false);
                assert.equal(result.toolName, kind);
                if (kind === 'read') assert.equal(result.content[0].text, 'fixture-read.');
                else assert.deepEqual(result.content, []);
            }
        },
        stats: () => ({notifications, rows, older, live: 0}),
        entries: () => active.get(0)?.view.entries ?? [],
        earlier: () => active.get(0)?.earlier ?? [],
        close() {
            for (const slot of active.values()) slot.detach();
            active.clear();
            rows = 0;
        },
    };
}

const count = Number(process.env.OBS_COUNT);
assert([0,1,4].includes(count));
assert(['text', 'probe', 'read', 'history'].includes(mode));
assert(['harness','server','client','page'].includes(tier));
const observers = tier === 'harness' ? durableObservers() :
    await roamObservers({load,context,world,setup:sessions,tier,durable:harness.durable,windowSize,limit});

// Size proxies outside the timer. Chord separately counts real binary frames.
const bytes = value => Buffer.byteLength(JSON.stringify(value));
function size(value) {
    if (value == null) return 0;
    if (typeof value === 'string') return Buffer.byteLength(value);
    if (ArrayBuffer.isView(value)) return value.byteLength;
    assert(['number', 'bigint'].includes(typeof value));
    return 8;
}
function sqlTotals(statements) {
    const result = {select: 0, dml: 0, pragma: 0, commits: 0, rows: 0, vm: 0, result_bytes: 0, select_payload_bytes: 0};
    for (const {method, sql, rows, steps, result: value} of statements) {
        if (method === 'prepare') continue;
        if (method === 'exec') {
            assert(['BEGIN IMMEDIATE','COMMIT'].includes(sql), sql);
            if (sql === 'COMMIT') result.commits++;
            continue;
        }
        if (method === 'all' || method === 'get') {
            assert(sql.startsWith('SELECT '), sql);
            result.select++;
            result.rows += rows;
            if (rows) {
                for (const row of method === 'all' ? value : [value]) {
                    result.result_bytes += bytes(row);
                    for (const item of Object.values(row)) result.select_payload_bytes += size(item);
                }
            }
        } else {
            assert.equal(method, 'run');
            assert(/^(?:INSERT|DELETE|UPDATE) /.test(sql), sql);
            result.dml++;
        }
        result.vm += steps;
    }
    return result;
}

async function phase(phase, run) {
    const before = observers.stats();
    const calls = faux.state.callCount;
    start();
    const time = performance.now();
    try {
        await run();
    } finally {
        stop();
    }
    const elapsed_us = Math.round((performance.now() - time) * 1000);
    const after = observers.stats();
    const older = phase.startsWith('history');
    const page = older ? observers.earlier() : observers.entries();
    const visible = page.filter(e => e.model?.[0]?.role !== 'system');
    const result = {
        side, tier, mode, count, phase, elapsed_us,
        entries: observers.entries().length, earlier: after.older - before.older,
        notifications: after.notifications - before.notifications, live: after.live - before.live,
        calls: faux.state.callCount - calls,
        window_min: min,
        entries_bytes: observers.entries().length ? bytes(observers.entries()) : 0,
        earlier_bytes: older ? bytes(page) : 0,
        ...encoding(visible),
        system_entries: page.length - visible.length,
    };
    if (process.env.OBS_TIMING) {
        assert.equal(events.length, 0);
    } else {
        Object.assign(result, sqlTotals(events.filter(e => e.db === path)));
        result.other_db = sqlTotals(events.filter(e => e.db !== path));
    }
    for (const key of Object.keys(after)) {
        if (key.startsWith('chord_')) result[key] = after[key] - before[key];
    }
    if (process.env.OBS_SQL) result.sql = events.map(({db,method,sql,steps,rows}) =>
        [db === path ? 'worker' : 'other',method,sql,steps,rows]);
    console.log('PHASE ' + JSON.stringify(result));
}
const join = async (index, last) => {
    await observers.attach(index);
    await observers.settled(index, last, 'text');
};
const ids = Array.from({length:count},(_,i) => i);
const history = mode === 'history';
try {
    for (let i=0; i<(history ? 32 : 4); i++) await turn(i);
    if (count) {
        await phase('first', () => join(0, history ? 31 : 3));
        assert.equal(observers.stats().rows, Math.min(windowSize(), history ? 65 : 9));
    }
    if (count > 1) await phase('more', () => Promise.all(ids.slice(1).map(i => join(i, history ? 31 : 3))));
    if (history) {
        const assembled = observers.entries().slice();
        for (const name of min === 8 ? ['history', 'history-rest'] : ['history']) {
            await phase(name, () => observers.history(0));
            const page = observers.earlier();
            assert.equal(page.length, Math.min(limit, 65 - assembled.length));
            assembled.unshift(...page);
        }
        assert.equal(observers.stats().older, 65 - min);
        const full = await allEntries(root);
        assert.equal(full.length, 65);
        assert.equal(full[1].model[0].role, 'system');
        const expected = tier === 'harness' ? full :
            full.map((await load('apps/roam/plugins/sessions/image-references.ts')).shownEntry);
        assert.deepEqual(assembled, expected);
        const visible = assembled.filter(e => e.model[0].role !== 'system');
        assert.equal(visible.length, 64);
        visible.forEach(({model: [message]}, i) => {
            assert.equal(message.role, i % 2 ? 'assistant' : 'user');
            const content = message.content;
            assert.equal(typeof content === 'string' ? content : content.at(-1).text,
                i % 2 ? 'done' : 'question ' + i / 2);
        });
    } else {
        await phase('live', async () => {
            await turn(4);
            await Promise.all(ids.map(i => observers.settled(i, 4, mode)));
        });
        const extra = Number(mode !== 'text');
        assert.equal((await allEntries(root)).length, 11 + 2 * extra);
        assert.equal(faux.state.callCount, 5 + extra);
        if (count) {
            assert.equal(observers.stats().rows, 9 + 2 + 2 * extra);
            await phase('detach', () => Promise.all(ids.map(i => observers.detach(i))));
            initial = false;
        }
        await phase('gap', () => turn(5));
        assert.equal(faux.state.callCount, 6 + extra);
        if (count) {
            await phase('reconnect', () => join(0, 5));
            const size = observers.stats().rows;
            if (tier === 'page') assert.equal(size, 13 + 2 * extra);
            else assert(size === Math.min(min, 13 + 2 * extra) || size === 13 + 2 * extra);
        }
    }
    if (count) {
        const expected = observers.entries().slice(-min);
        await observers.close();
        await phase('reopen', () => join(0, history ? 31 : 5));
        assert.deepEqual(observers.entries(), expected);
    }
} finally {
    await observers.close();
    await close();
}
