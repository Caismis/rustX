import assert from 'node:assert/strict';
import { statSync } from 'node:fs';
import { encoding } from './encoding.mjs';
import { createInterface } from 'node:readline';

const { AppServerClient } = await import(process.cwd() + '/src/client/app-server.ts');
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const receive = async () => JSON.parse((await lines.next()).value);
const { endpoint, token, id, warm, mode, tier, count, meter } = await receive();
const passive = tier === 'browse' || tier === 'restart';
const clients = [];
const following = new Set();
function counters() {
  return { checkpoint_bytes: 0, view_bytes: 0, delta_bytes: 0, inbound: {} as Record<string, {frames: number; bytes: number}>, notifications: 0, bytes: 0, frames: 0, views: 0, deltas: 0, publishes: 0, requests: [] as string[], pages: [] as { at: string; limit: number; returned: number }[], heads: [] as number[] };
}
let stats = counters();
const sockets = new Set();
class MeteredSocket extends WebSocket {
  pending = new Map();
  send(data) {
    const {id, method, params} = JSON.parse(data);
    if (id != null && method) {
      this.pending.set(id, method === 'session/history' ? { at: params.at.type, limit: params.limit } : method);
      stats.requests.push(method);
    }
    super.send(data);
  }
}
function socket(url, protocols) {
  const ws = new MeteredSocket(url, protocols);
  sockets.add(ws);
  ws.addEventListener('close', () => sockets.delete(ws));
  ws.addEventListener('message', ({ data }) => {
    const bytes = Buffer.byteLength(data);
    stats.bytes += bytes;
    stats.frames++;
    const frame = JSON.parse(data);
    const request = ws.pending.get(frame.id);
    const route = frame.method ?? (typeof request === 'string' ? request : request?.at ? 'session/history' : 'unmatched');
    const inbound = stats.inbound[route] ??= { frames: 0, bytes: 0 };
    inbound.frames++;
    inbound.bytes += bytes;
    if (route === 'session/checkpoint') stats.checkpoint_bytes += bytes;
    if (route === 'session/view') stats.view_bytes += bytes;
    if (route === 'session/delta') stats.delta_bytes += bytes;
    if (!frame.method) {
      if (frame.result?.type === 'session_history') {
        stats.pages.push({ ...request, returned: frame.result.window.page.entries?.length ?? 0 });
      }
      if (frame.result?.type === 'checkpoint') {
        stats.heads.push(frame.result.checkpoint.snapshot.transcript.entries?.length ?? 0);
      }
      ws.pending.delete(frame.id);
    }
    if (frame.method && frame.id == null) stats.notifications++;
    if (frame.method === 'session/view') stats.views++;
    if (frame.method === 'session/delta') stats.deltas++;
  });
  return ws;
}
const view = client => client.getSnapshot().views[id];
const page = client => passive ? view(client)?.preview?.history : view(client)?.history;
const rows = client => page(client)?.page.entries ?? [];
function waitForAnswer(client, i, turnId?) {
  return new Promise<void>((resolve, reject) => {
    const timeout = setTimeout(() => {
      const v = view(client);
      reject(Error(JSON.stringify({ i, turnId, error: v?.error, observation: v?.observationState,
        entries: rows(client).length, attempt: v?.snapshot?.attempt?.phase, status: v?.threadStatus })));
    }, 10000);
    const check = () => {
      const v = view(client);
      if (passive) {
        if (v?.passiveHistory !== 'observing' || page(client)?.loading || page(client)?.initialLoading) return;
      } else if (v?.observationState !== 'following') return;
      const attempt = v.snapshot?.attempt;
      if (turnId && (attempt?.attempt_id !== turnId || attempt.phase.type !== 'settled'
          || attempt.phase.outcome.type !== 'completed')) return;
      if (!rows(client).some(({item: {message}}) => message?.role === 'assistant'
          && message.content.some(b => b.text === `answer-${i}.`))) return;
      if (mode === 'read' && i >= warm) {
        const results = rows(client).filter(e => e.item.message?.role === 'tool').map(e => e.item.message);
        assert.equal(results.length, 1);
        assert.equal(results[0].tool_call_id, 'call_read');
        assert.equal(results[0].tool_id, 'tool-read');
        assert.equal(results[0].result.status.type, 'success');
        assert.deepEqual(results[0].result.content, [{type: 'text', text: 'fixture-read.'}]);
      }
      clearTimeout(timeout);
      unsubscribe();
      resolve();
    };
    const unsubscribe = client.subscribe(check);
    check();
  });
}
async function attach(i, client = new AppServerClient(socket)) {
  const fresh = !clients.includes(client);
  if (fresh) {
    clients.push(client);
    client.setSessionAdmission(async (_id, current) => ({ current, validate: async () => current() }));
    client.subscribe(() => stats.publishes++);
  }
  await client.connect(endpoint, token);
  if (passive) assert(await client.browseHistory(id, () => true));
  else if (fresh) await client.attach(id);
  await waitForAnswer(client, i);
  following.add(client);
}
async function submit(i, observed) {
  console.log(i);
  const turnId = await receive();
  if (observed) await Promise.all(clients.map(c => waitForAnswer(c, i, turnId)));
}
async function measure(phase, work) {
  if (meter) {
    console.log('BEGIN');
    await receive();
  }
  stats = counters();
  const before = following.size ? rows(clients[0]).length : 0;
  const start = performance.now();
  await work();
  const elapsed_us = Math.round((performance.now() - start) * 1000);
  const at_endpoint = meter ? statSync(meter).size : undefined;
  const sizes = [...following].map(c => rows(c).length);
  assert.equal(sockets.size, sizes.length);
  const atEndpoint = stats;
  const entries = sizes.length ? rows(clients[0]) : [];
  stats = counters();
  // Account for outstanding display-summary and related requests before starting another phase.
  const pending = () => [...sockets].some(ws => ws.pending.size);
  do {
    await new Promise(resolve => setImmediate(resolve));
    assert(performance.now() - start < 20000, 'outstanding Web RPC');
    if (pending()) await new Promise(resolve => setTimeout(resolve, 1));
  } while (pending());
  const earlier = phase.startsWith('history') ? entries.slice(0, entries.length - before) : [];
  const bytes = a => a.length ? Buffer.byteLength(JSON.stringify(a)) : 0;
  console.log('PHASE ' + JSON.stringify({ mode, count, phase, elapsed_us, ...atEndpoint,
    tier, at_endpoint, drained_bytes: atEndpoint.bytes + stats.bytes, ...encoding(phase.startsWith('history') ? earlier : entries),
    entries_bytes: bytes(entries), earlier: earlier.length, earlier_bytes: bytes(earlier), trailing: stats,
    entries: sizes.reduce((a, b) => a + b, 0), sizes }));
  if (meter) await receive();
}
const lastWarm = passive && mode === 'read' ? warm : warm - 1;
if (count) await measure('first', () => attach(lastWarm));
if (count > 1) await measure('more', () => Promise.all(Array.from({length: count - 1}, () => attach(lastWarm))));
if (mode === 'history') {
  async function older(c) {
    const before = rows(c);
    await c.loadEarlier(id);
    assert(rows(c).length > before.length && BigInt(rows(c)[0].cursor) < BigInt(before[0].cursor));
  }
  if (!passive) await measure('history', () => older(clients[0]));
  for (const c of clients.slice(1)) assert.equal(rows(c).length, passive ? 64 : 8);
  {
    const c = clients[0];
    assert.equal(rows(c).length, 2 * warm);
    rows(c).forEach(({item: {message}}, j) => {
      assert.equal(message.role, j % 2 ? 'assistant' : 'user');
      assert.deepEqual(message.content.map(b => b.text), [`${j % 2 ? 'answer' : 'question'}-${Math.floor(j/2)}.`]);
    });
  }
} else if (!passive) {
  const identities = c => rows(c).map(e => [e.cursor, e.item.message.id]);
  const prefix = clients.map(identities);
  await measure('live', () => submit(warm, true));
  const committed = clients.map(identities);
  for (let j = 0; j < clients.length; j++) {
    assert.deepEqual(committed[j].slice(0, prefix[j].length), prefix[j]);
    assert.equal(committed[j].length, prefix[j].length + (mode === 'read' ? 4 : 2));
    assert.deepEqual(committed[j], committed[0]);
  }
  if (count) await measure('detach', async () => {
    await Promise.all(clients.map(c => c.disconnect()));
    following.clear();
  });
  await measure('gap', () => submit(warm + 1, false));
  if (count) {
    await measure('reconnect', () => attach(warm + 1, clients[0]));
    const merged = identities(clients[0]);
    assert.deepEqual(merged.slice(0, -2), committed[0]);
    assert.equal(new Set(merged.map(([cursor]) => cursor)).size, merged.length);
    assert.deepEqual(rows(clients[0]).slice(-2).map(e => e.item.message.content[0].text),
      [`question-${warm + 1}.`, `answer-${warm + 1}.`]);
  }
}
await Promise.all(clients.map(c => c.dispose()));
if (count) {
  clients.length = 0;
  following.clear();
  await measure('reopen', () => attach(passive || mode === 'history' ? lastWarm : warm + 1));
  await clients[0].dispose();
}
process.stdin.destroy();
