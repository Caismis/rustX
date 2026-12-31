import { expect, it } from 'vitest';
import { interactionBody } from '../../protocol/app-server/interaction';
import { resumableViews } from '../src/app/navigation/preferences';
import { interaction, Server, snapshot } from './fixture';

const stress = process.env.RUSTX_SESSION_COST;
const sizes = stress ? stress.split(',').map(Number) : [12];

async function switchTabs(tabs: number, mode: 'idle' | 'unread' | 'lostClaim') {
  const server = new Server();
  const ids = Array.from({ length: tabs }, (_, i) => String(i));
  server.snapshots.clear();
  for (const id of ids) server.snapshots.set(id, snapshot(id));
  const { client } = server;
  const count = (method: string) => server.requests.filter(row => row.request.method === method).length;
  try {
    await server.connect();
    for (const [index, id] of ids.entries()) {
      const previous = ids[index - 1];
      if (mode === 'lostClaim' && previous) server.held.add('session/detach');
      const retiring = client.focusSession(id);
      if (mode === 'lostClaim' && previous) {
        const detach = await server.waitFor('session/detach', index);
        server.commit(detach);
        server.socket.deliver({ jsonrpc: '2.0', id: detach.id, error: { code: -32000, message: 'Acknowledgement lost' } });
      }
      await retiring;
      await client.attach(id);
      if (mode === 'unread') {
        const notify = (status: 'active' | 'idle', revision: number) => server.socket.deliver({
          jsonrpc: '2.0', method: 'thread/status/changed',
          params: { threadId: 'conversation-' + id, revision: String(revision), status: status === 'active' ? { type: status, activeFlags: [] } : { type: status }, runtimeIncarnation: '1' },
        });
        notify('active', 10000 + index * 2);
        if (previous) server.socket.deliver({ jsonrpc: '2.0', method: 'thread/status/changed',
          params: { threadId: 'conversation-' + previous, revision: String(9999 + index * 2), status: { type: 'idle' }, runtimeIncarnation: '1' } });
      }
    }
    const held = server.claims().length;
    expect(resumableViews(ids, client.getSnapshot())).toEqual(ids);
    const hidden = ids.slice(0, -1).map(id => client.getSnapshot().views[id]);
    expect(hidden.every(view => !view.snapshot && !view.history && !view.trace && !view.target)).toBe(true);
    if (mode === 'unread') expect(hidden.every(view => view.background === 'unread')).toBe(true);
    const releases = count('session/detach');
    await client.disconnect();
    const before = count('thread/resume');
    await server.connect();
    await client.waitForAttachment(ids.at(-1)!, () => true);
    expect(server.claims().map(row => row.session_id)).toEqual(ids.slice(-1));
    expect(resumableViews(ids, client.getSnapshot())).toEqual(ids);
    expect(count('thread/read')).toBe(0);
    return { tabs, mode, releases, held, reconnect: count('thread/resume') - before };
  } finally {
    await client.dispose();
  }
}

async function readForms(questions: number) {
  const server = new Server();
  const forms = Array.from({ length: questions }, (_, i) => interaction('questionnaire', 'A', 'q' + i));
  const headers = forms.map((form, source_offset) => ({ ...form, source_offset, body: null, body_complete: false }));
  server.snapshots.get('A')!.pending_interactions = headers;
  server.handlers.set('item/interaction/valueRead', request => {
    if (request.method !== 'item/interaction/valueRead') throw Error('Expected an interaction range');
    const { interaction, offset, path } = request.params;
    const data = JSON.stringify(forms.find(form => form.request_id === interaction.interaction_id)!.body);
    return { type: 'interaction_value_chunk', interaction, path, offset, readable_end: data.length,
      bytes_base64: btoa(data), next_offset: null };
  });
  const { client } = server;
  try {
    await server.attached('A');
    const pending = client.pendingInteractions('A');
    expect(pending).toHaveLength(questions);
    const samples: number[] = [];
    for (let round = 0; round < 8; round++) {
      for (const [index, header] of pending.entries()) {
        const started = performance.now();
        client.selectInteraction('A', header.interaction);
        const read = () => client.loadInteractionBody('A', header);
        await Promise.all([read(), read()]);
        samples.push(performance.now() - started);
        expect(client.interactionBody('A', header)).toEqual(interactionBody(forms[index]!));
      }
    }
    const values = server.requests.filter(r => r.request.method === 'item/interaction/valueRead').length;
    const pages = server.requests.filter(r => r.request.method === 'conversation/checkpointPage').length;
    return { questions, values, pages, complete: pending.every(header => client.interactionBody('A', header)), samples };
  } finally {
    await client.dispose();
  }
}

it.each(sizes)('counts held and reconnected views after visiting %i tabs', async tabs => {
  expect(Number.isSafeInteger(tabs) && tabs >= 1).toBe(true);
  for (const mode of ['idle', 'unread', 'lostClaim'] as const) {
    const result = await switchTabs(tabs, mode);
    if (stress) console.log(JSON.stringify(result));
    expect(result).toMatchObject({ held: 1, reconnect: 1, releases: tabs - 1 });
  }
}, 30_000);

it.each([1, 2, 3])('counts reads for %i unanswered questions', async count => {
  const result = await readForms(count);
  expect(result).toMatchObject({ complete: true, values: count, pages: 0 });
  if (stress) console.log(JSON.stringify(result));
});

if (stress) it('measures eight visits to each of two forms across fifty independent sessions', async () => {
  const samples: number[] = [];
  let complete = 0, pages = 0, values = 0;
  for (let i = 0; i < 50; i++) {
    const result = await readForms(2);
    pages += result.pages;
    values += result.values;
    complete += Number(result.complete);
    samples.push(...result.samples);
  }
  samples.sort((a, b) => a - b);
  const total = { complete, pages, values };
  console.log(JSON.stringify({ ...total, visits: samples.length, p95_ms: samples[Math.ceil(samples.length * 0.95) - 1] }));
  expect(total).toEqual({ complete: 50, pages: 0, values: 100 });
}, 30_000);
