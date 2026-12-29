import { expect, it, vi } from 'vitest';
import { interactionBody } from '../../protocol/app-server/interaction';
import { RecentInactiveViews, recentViewSnapshot } from '../src/app/navigation/recent-views';
import { RpcFailure } from '../src/client/errors';
import { interaction, Server, snapshot } from './fixture';

const stress = process.env.RUSTX_SESSION_COST;
const sizes = stress ? stress.split(',').map(Number) : [12];

async function switchTabs(tabs: number, mode: 'idle' | 'unread' | 'lostClaim') {
  const server = new Server();
  const ids = Array.from({ length: tabs }, (_, i) => String(i));
  server.snapshots.clear();
  for (const id of ids) server.snapshots.set(id, snapshot(id));
  const { client } = server;
  const attention = new Set(mode === 'unread' ? ids : []);
  const releases: Promise<boolean>[] = [];
  let visible: string | undefined;
  const recent = new RecentInactiveViews(() => ({
    ...recentViewSnapshot(client.getSnapshot(), new Set(), visible), attention,
  }), (id, claim) => {
    const result = client.releaseHeldView(id, mode === 'lostClaim' ? { ...claim, generation: -1 } : claim);
    releases.push(result);
    return result;
  });
  try {
    await server.connect();
    let refused = 0;
    for (const id of ids) {
      visible = id;
      recent.show(id);
      try {
        await client.attach(id);
      } catch (error) {
        if (!(error instanceof RpcFailure) || error.error.data?.kind !== 'invalid_state' || server.claims().length !== 32) throw error;
        refused++;
      }
    }
    attention.clear();
    recent.sync();
    await Promise.all(releases);
    recent.sync();
    const held = server.claims().length;
    if (!refused) expect(server.claims().some(target => target.session_id === visible)).toBe(true);
    await client.disconnect();
    const start = server.requests.length;
    await server.connect();
    await vi.waitFor(() => expect(server.claims()).toHaveLength(held), { interval: 1 });
    const reconnect = server.requests.slice(start).filter(r => r.request.method === 'thread/resume').length;
    return { tabs, mode, releases: releases.length, held, refused, reconnect };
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
    expect(result.reconnect).toBe(result.held);
    expect(result.refused).toBe(mode === 'idle' ? 0 : Math.max(tabs - 32, 0));
    expect(result.held).toBe(mode === 'idle' ? Math.min(11, tabs) : Math.min(32, tabs));
    expect(result.releases).toBe(mode === 'unread' ? 0 : Math.max(tabs - 11, 0));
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
