import { threadFor } from '../../protocol/app-server/testing.ts';
import { afterEach, expect, it } from 'vitest';
import { firstSubmissions } from '../src/app/new-conversation/first-submit';
import { firstSubmitPort } from '../src/app/new-conversation/port';
import { Server, snapshot } from './fixture';
import { routeFixture } from './shell-navigation-fixture';
import { userSettingsTarget } from '../src/app/settings/projection';
import type { ProductHostWorkspaces } from '../shared/workspaces/host';

const servers: Server[] = [];
afterEach(() => servers.splice(0).forEach(server => server.client.disconnect()));

async function fixture() {
  const server = new Server();
  servers.push(server);
  await server.connect();
  const host: ProductHostWorkspaces = { ...server.workspaceHost, resolveWorkspace: async id => ({ cwd: id === 'workspace-a' ? '/workspace/A' : '/workspace/B' }) };
  return { server, host, requests: () => server.requests.map(row => row.request) };
}

it.each(['attachment', 'Settings', 'same Session', 'Workflows', 'discarded failure'] as const)('creation ACK preserves the first Send across %s while attachment is pending', async outcome => {
  const f = await fixture(), navigation = routeFixture(f.server.client, f.host);
  navigation.actor.send({ type: 'DRAFT', workspaceId: 'workspace-a' });
  const { binding, control } = navigation.actor.getSnapshot().context, generation = f.server.client.getSnapshot().generation;
  const session = { id: 'created', active_node: 'created-node', active_conversation_id: 'created-conversation', node_count: 1, created_at: '0', updated_at: '0' };
  f.server.handlers.set('thread/start', () => ({thread:threadFor(session), type: 'session_transition', session }));
  f.server.summaries.set(session.id, { cwd: '/workspace/A' });
  f.server.snapshots.set(session.id, { ...snapshot(session.id), conversation_id: session.active_conversation_id });
  f.server.nodeSnapshots.set(session.active_node, f.server.snapshots.get(session.id)!);
  f.server.held.add('thread/start'); f.server.held.add('thread/resume');
  const port = firstSubmitPort(f.server.client, f.host, navigation.capture(), () => {
    navigation.actor.send({ type: 'CREATE', control, binding: String(binding) });
    const pending = navigation.actor.getSnapshot().context.pending;
    return sessionId => { navigation.actor.send({ type: 'CREATED', sessionId, control, generation, pending }); return navigation.capture(); };
  });
  const work = firstSubmissions(f.server.client).submit(String(binding), { workspaceId: 'workspace-a', text: 'One retained initialization', files: [] }, port);
  const create = await f.server.waitFor('thread/start', 1);
  expect(create.params).toMatchObject({ submission: true });
  // Creation acknowledges before the held native attachment completes.
  f.server.reply(create);
  const attach = await f.server.waitFor('thread/resume', 1);
  expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'session-draft', sessionId: session.id });
  expect(firstSubmissions(f.server.client).draft(String(binding))?.phase).toBe('attaching');
  if (outcome === 'Settings') navigation.actor.send({ type: 'SETTINGS', destination: { type: 'OPEN', target: userSettingsTarget } });
  else if (outcome === 'same Session') navigation.actor.send({ type: 'OPEN', destination: { kind: 'session', sessionId: session.id, sidebar: true } });
  if (outcome === 'Workflows') navigation.actor.send({ type: 'WORKFLOWS' });
  if (outcome === 'discarded failure') {
    f.server.socket.deliver({ jsonrpc: '2.0', id: attach.id, error: { code: -32000, message: 'initialization failed', data: { kind: 'operation_failed' } } });
    expect(await work).toBe(false);
    const submissions = firstSubmissions(f.server.client), flow = submissions.draft(String(binding))!;
    expect(flow).toMatchObject({ phase: 'failed', session: { id: session.id } });
    expect(submissions.discard(flow)).toBe(true);
    expect(f.requests().filter(row => row.method === 'thread/start')).toHaveLength(1);
    expect(f.requests().filter(row => row.method === 'inbound/queue')).toHaveLength(0);
    navigation.actor.send({ type: 'DRAFT', workspaceId: 'workspace-b' });
    return;
  }
  f.server.reply(attach);
  expect(await work).toBe(true);
  expect(navigation.actor.getSnapshot().context.route).toEqual(outcome === 'Workflows' ? { kind: 'workflows' } : outcome === 'Settings' ? { kind: 'settings' } : { kind: 'session', sessionId: session.id });
  expect(f.requests().filter(row => row.method === 'thread/start')).toHaveLength(1);
  expect(f.requests().filter(row => row.method === 'inbound/queue')).toHaveLength(1);
});
it.each([
  { outcome: 'admitted', next: 'Workspace selection' }, { outcome: 'admitted', next: 'New Conversation' },
  { outcome: 'discarded failure', next: 'Workspace selection' }, { outcome: 'discarded failure', next: 'Workspace picker' },
  { outcome: 'discarded failure', next: 'New Conversation' },
] as const)('Settings before creation ACK permits $next after $outcome with a fresh editable binding', async ({ outcome, next }) => {
  const f = await fixture(), navigation = routeFixture(f.server.client, f.host);
  navigation.actor.send({ type: 'DRAFT', workspaceId: 'workspace-a' });
  const { binding, control } = navigation.actor.getSnapshot().context, generation = f.server.client.getSnapshot().generation;
  const session = { id: 'created', active_node: 'created-node', active_conversation_id: 'created-conversation', node_count: 1, created_at: '0', updated_at: '0' };
  f.server.handlers.set('thread/start', () => ({thread:threadFor(session), type: 'session_transition', session }));
  f.server.summaries.set(session.id, { cwd: '/workspace/A' });
  f.server.snapshots.set(session.id, { ...snapshot(session.id), conversation_id: session.active_conversation_id });
  f.server.nodeSnapshots.set(session.active_node, f.server.snapshots.get(session.id)!);
  f.server.held.add('thread/start'); f.server.held.add('thread/resume');
  const port = firstSubmitPort(f.server.client, f.host, navigation.capture(), () => {
    navigation.actor.send({ type: 'CREATE', control, binding: String(binding) });
    const pending = navigation.actor.getSnapshot().context.pending;
    return sessionId => { navigation.actor.send({ type: 'CREATED', sessionId, control, generation, pending }); return navigation.capture(); };
  });
  const submissions = firstSubmissions(f.server.client);
  const work = submissions.submit(String(binding), { workspaceId: 'workspace-a', text: 'One admitted message', files: [] }, port);
  const create = await f.server.waitFor('thread/start', 1);
  expect(create.params).toMatchObject({ submission: true });
  navigation.actor.send({ type: 'SETTINGS', destination: { type: 'OPEN', target: userSettingsTarget } });
  navigation.actor.send({ type: 'DRAFT', workspaceId: 'workspace-b' });
  expect(navigation.actor.getSnapshot().context).toMatchObject({ binding, route: { kind: 'settings' }, home: { kind: 'new-conversation', workspaceId: 'workspace-a' } });
  f.server.reply(create);
  const attach = await f.server.waitFor('thread/resume', 1);
  expect(navigation.actor.getSnapshot().context.route).toEqual({ kind: 'settings' });
  if (outcome === 'discarded failure') {
    f.server.socket.deliver({ jsonrpc: '2.0', id: attach.id, error: { code: -32000, message: 'initialization failed', data: { kind: 'operation_failed' } } });
    expect(await work).toBe(false);
    const failed = submissions.draft(String(binding))!;
    expect(failed).toMatchObject({ phase: 'failed', session: { id: session.id } });
    expect(submissions.discard(failed)).toBe(true);
    expect(submissions.draft(String(binding))?.phase).toBe('discarded');
  } else {
    f.server.reply(attach);
    expect(await work).toBe(true);
    expect(submissions.draft(String(binding))?.phase).toBe('admitted');
  }
  navigation.actor.send({ type: 'HOME' });
  await import('xstate').then(({ waitFor }) => waitFor(navigation.actor, state => state.matches('idle')));
  if (next === 'Workspace picker') navigation.actor.send({ type: 'DRAFT' });
  if (next === 'Workspace picker') navigation.actor.send({ type: 'DRAFT.WORKSPACE', workspaceId: 'workspace-b' });
  else navigation.actor.send({ type: 'DRAFT', workspaceId: next === 'Workspace selection' ? 'workspace-b' : undefined });
  const fresh = navigation.actor.getSnapshot().context.binding;
  expect(fresh).not.toBe(binding);
  if (next === 'New Conversation') navigation.actor.send({ type: 'DRAFT.WORKSPACE', workspaceId: 'workspace-b' });
  expect(navigation.actor.getSnapshot().context).toMatchObject({ binding: fresh, route: { kind: 'new-conversation', workspaceId: 'workspace-b' } });
  expect(submissions.draft(String(fresh))).toBeUndefined();
  expect(f.requests().filter(row => row.method === 'thread/start')).toHaveLength(1);
  expect(f.requests().filter(row => row.method === 'inbound/queue')).toHaveLength(outcome === 'admitted' ? 1 : 0);
});
