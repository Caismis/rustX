import assert from 'node:assert/strict';
import { copyFileSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { connections, root, path, faux, turn, start, stop, close, side, mode, requests,
    events, allEntries, transactions } from './pi-fixture.mjs';

const marker = process.argv[5];
for (let i = 0; i < 4; i++) await turn(i);
const before = await allEntries(root);
assert.equal(before.length, 9);
assert.equal(faux.state.callCount, 4);
const db = [...connections].find(c => c.location() === path);
assert(db, JSON.stringify([...connections].map(c => c.location())));
start();
const control = db.prepare('SELECT 123');
control.get();
control.get();
stop();
assert.deepEqual(events.map(e => [e.method, e.steps]), [['prepare', undefined], ['get', 4], ['get', 4]]);
events.length = 0;
const changes = () => db.prepare('SELECT total_changes() AS n').get().n;
db.exec('PRAGMA wal_checkpoint(TRUNCATE)');
assert.equal(statSync(path + '-wal').size, 0);
const pages = process.env.METER_PAGES;
if (pages) copyFileSync(path, resolve(pages, 'base'));
const initial = changes();
start();
await turn(4);
stop();
const changed = changes() - initial;
const wal = readFileSync(path + '-wal');
if (pages) writeFileSync(resolve(pages, 'frames'), wal);
const page = wal.readUInt32BE(8);
const frames = (wal.length - 32) / (page + 24);
assert(Number.isInteger(frames));
const commitFrames = [];
for (let pos = 32; pos < wal.length; pos += page + 24) {
    assert(wal.subarray(pos + 8, pos + 16).equals(wal.subarray(16, 24)));
    if (wal.readUInt32BE(pos + 4)) commitFrames.push(1 + (pos - 32) / (page + 24));
}
assert.equal(commitFrames.at(-1), frames);
const entries = await allEntries(root);
const messages = entries.flatMap(e => e.model ?? []);
const text = m => typeof m.content === 'string' ? m.content : m.content.at(-1)?.text;
const tools = Number(mode !== 'text');
assert.equal(entries.length, 11 + 2 * tools);
assert.equal(messages.length, entries.length);
assert.equal(requests.length, 1 + tools);
assert.equal(faux.state.callCount, 5 + tools);
for (const input of [messages, ...requests]) {
    assert.deepEqual(input.filter(m => m.role === 'user').map(text),
        Array.from({length: 5}, (_, i) => 'question ' + i));
    assert.deepEqual(input.filter(m => m.role === 'assistant' && m.stopReason === 'stop').map(text),
        Array(input === messages ? 5 : 4).fill('done'));
}
assert.equal(messages.at(-1).role, 'assistant');
assert.equal(text(messages.at(-1)), 'done');
if (tools) {
    for (const input of [messages, requests[1]]) {
        const results = input.filter(m => m.role === 'toolResult');
        assert.equal(results.length, 1);
        const [result] = results;
        assert.equal(result.toolCallId, 'call-probe');
        assert.equal(result.toolName, mode);
        assert.equal(result.isError, false);
        if (mode === 'read') assert.equal(text(result), marker);
        else assert.deepEqual(result.content, []);
    }
}
for (const event of events) {
    assert.equal(event.db, path);
    delete event.db;
}
await close();
console.log(JSON.stringify({ side, mode, transactions, changes: changed, commits: commitFrames.length, commitFrames, frames, page_bytes: page,
    previous_entries: before.length, final_entries: entries.length,
    request_lengths: requests.map(input => input.length),
    wal_bytes: wal.length, model_calls: faux.state.callCount - 4, events }));
