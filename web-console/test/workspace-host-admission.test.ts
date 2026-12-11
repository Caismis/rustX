import { threadFor } from '../../protocol/app-server/testing.ts';
import { settingsReceipt } from './fixture';
// @vitest-environment node
/** Final operation admission against a real Product Host process (Node only). */
import { afterEach, expect, it, vi } from 'vitest';
import { mkdirSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { FixtureWorkspaceHost as LocalWorkspaceHost } from './fixture-workspace-host.ts';
import { firstSubmitPort } from '../src/app/new-conversation/port';
import { RequestNotDispatched } from '../src/client/errors';
import { WorkspaceAuthority } from '../src/workspaces/authority';
import { WorkspaceSessionAdmission } from '../src/workspaces/session-admission';
import type { ProductHostWorkspaces } from '../shared/workspaces/host';
import { Server, endpoint, snapshot } from './fixture';

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
const directories: string[] = [];
afterEach(() => { directories.splice(0).forEach(path => rmSync(path, { force: true, recursive: true })); });

/** Product Host backed by a fixture Server registry. Its Nth catalog read can be held. */
function realHost(server: Server) {
  const directory = mkdtempSync(join(tmpdir(), 'workspace-admission-')); directories.push(directory);
  const root = join(directory, 'A'); mkdirSync(root);
  const cwd = realpathSync(root);
  const createLocal = () => new LocalWorkspaceHost({ endpoint, metadataFile: join(directory, 'registrations.json'), registrations: [{ id: 'a', cwd: root, displayName: 'A' }] });
  let local = createLocal();
  let calls = 0;
  const holds = new Map<number, { entered: () => void; released: Promise<void> }>();
  const lists: string[] = [];
  const classifyLocations = vi.fn(async () => { throw new Error('Host must not classify paths for execution'); });
  const unused = async () => { throw new Error('unused'); };
  const host: ProductHostWorkspaces = {
    listWorkspaces: async () => {
      const hold = holds.get(++calls);
      if (hold) { hold.entered(); await hold.released; }
      const catalog = await local.listWorkspaces(); lists.push(catalog.authorityId); return catalog;
    },
    classifyLocations,
    renameWorkspace: unused, selectWorkspace: async () => {}, reorderWorkspace: unused, removeWorkspace: unused,
    resolveWorkspace: (id, endpoint) => local.resolveWorkspace(id, endpoint),
  };
  server.handlers.set('session/settings', () => (settingsReceipt({ cwd },'0')));
  server.handlers.set('thread/start', () => ({  thread: threadFor({ id: 'A', active_node: 'node-A', active_conversation_id: 'conversation-A', node_count: 1, created_at: '0', updated_at: '0' }), type: 'session_transition', session: { id: 'A', active_node: 'node-A', active_conversation_id: 'conversation-A', node_count: 1, created_at: '0', updated_at: '0' } }));
  const authority = new WorkspaceAuthority(host);
  const accepted = vi.fn(); authority.subscribe(accepted);
  server.client.setSessionAdmission(new WorkspaceSessionAdmission(authority, server.client).admit);
  return { root, authority, accepted, lists, classifyLocations, host, calls: () => calls,
    replaceHost: () => { local = createLocal(); },
    removeWorkspace: async () => { const scope = await local.listWorkspaces(); await local.removeWorkspace(scope, scope.workspaces[0].id); },
    workspaceId: async () => (await local.listWorkspaces()).workspaces[0].id,
    /** Hold catalog read number `at` (1-based) until released. */
    holdList: (at: number) => {
      const entered = deferred<void>(), released = deferred<void>();
      holds.set(at, { entered: () => entered.resolve(), released: released.promise });
      return { entered: entered.promise, release: () => released.resolve() };
    } };
}
type RealHost = ReturnType<typeof realHost>;

/** Hold six real attachment lifetimes, after their native/Host admission. */
async function holdSixAttachments(server: Server) {
  server.held.add('thread/resume');
  const openings: Promise<void>[] = [];
  for (const [index, id] of ['A', 'B', 'C', 'D', 'E', 'F'].entries()) {
    server.snapshots.set(id, snapshot(id));
    const opening = server.client.attach(id, `node-${id}`);
    void opening.catch(() => {}); // Cleanup disconnect settles every still-owned actor.
    openings.push(opening);
    await server.waitFor('thread/resume', index + 1);
  }
  const requests = server.requests.filter(row => row.request.method === 'thread/resume');
  expect(requests).toHaveLength(6);
  const settings = server.requests.filter(row => row.request.method === 'session/settings');
  expect(server.client.getSnapshot().views.A.nodeId).toBe('node-A');
  expect(server.loaded.size).toBe(0);
  return { openings, requests, settingsCount: settings.length, reads: server.requests.filter(row => row.request.method === 'session/read').length };
}

it.each(['known', 'unknown'] as const)('bounded metadata admission for a %s node reaches intent while six cold attachment replies remain held', async selection => {
  const server = new Server(); await server.connect();
  const f = realHost(server);
  let held: Awaited<ReturnType<typeof holdSixAttachments>> | undefined;
  let submitting: Promise<unknown> | undefined;
  try {
    held = await holdSixAttachments(server);
    const id = selection === 'known' ? 'A' : 'G';
    if (selection === 'unknown') {
      server.snapshots.set(id, snapshot(id));
      expect(server.client.getSnapshot().views[id]?.nodeId).toBeUndefined();
    }
    const requests = vi.spyOn(server.client, 'request');
    const port = firstSubmitPort(server.client, f.host, () => true, () => () => {}, true);
    submitting = port.readExisting!(id);
    void submitting.catch(() => {});
    const intent = await server.waitFor('session/submissionIntent', 1);
    expect(intent.params).toEqual({ session_id: id, node_id: `node-${id}` });
    expect(server.requests.filter(row => row.request.method === 'thread/resume')).toEqual(held.requests);
    expect(server.loaded.size).toBe(0); // No attachment response released to free a slot.
    expect(server.requests.filter(row => row.request.method === 'session/settings')).toHaveLength(held.settingsCount);
    expect(f.classifyLocations).not.toHaveBeenCalled();
    expect(requests.mock.calls.filter(([request]) => request.method === 'session/read')).toHaveLength(selection === 'known' ? 0 : 1);
    expect(server.requests.filter(row => row.request.method === 'session/read')).toHaveLength(held.reads + (selection === 'known' ? 0 : 1));

    // A previously unseen Session can begin attachment after its intent has
    // reached Native; its separate lifecycle position does not consume ordinary RPCs.
    if (selection === 'unknown') {
      const opening = server.client.attach(id, `node-${id}`);
      void opening.catch(() => {});
      held.openings.push(opening);
    }
    server.held.delete('thread/resume');
    for (const { request, socket } of held.requests) server.reply(request, socket);
    await Promise.all(held.openings);
    await expect(submitting).resolves.toEqual({ id, node: `node-${id}`, conversation: `conversation-${id}` });
    expect(server.requests.filter(row => row.request.method === 'session/submissionIntent')).toHaveLength(1);
  } finally {
    server.client.disconnect();
    await Promise.allSettled([...(held?.openings ?? []), ...(submitting ? [submitting] : [])]);
  }
});

it.each([false, true])('first-submit creation with six cold peers; registration removed=%s', async removed => {
  const server = new Server(); await server.connect();
  const f = realHost(server);
  let held: Awaited<ReturnType<typeof holdSixAttachments>> | undefined;
  let final: ReturnType<RealHost['holdList']> | undefined;
  let creating: ReturnType<ReturnType<typeof firstSubmitPort>['create']> | undefined;
  let attaching: Promise<void> | undefined;
  try {
    held = await holdSixAttachments(server);
    server.snapshots.set('G', snapshot('G'));
    server.handlers.set('thread/start', () => ({  thread: threadFor({ id: 'G', active_node: 'node-G', active_conversation_id: 'conversation-G', node_count: 1, created_at: '0', updated_at: '0' }), type: 'session_transition', session: { id: 'G', active_node: 'node-G', active_conversation_id: 'conversation-G', node_count: 1, created_at: '0', updated_at: '0' } }));
    server.held.add('thread/start');
    const port = firstSubmitPort(server.client, f.host, () => true, () => () => {});
    const acknowledged = vi.fn();
    const draft = { workspaceId: await f.workspaceId(), text: 'new authorized input', files: [] };
    final = f.holdList(f.calls() + 2);
    creating = port.create(draft, acknowledged);
    const outcome = creating.catch(error => error);
    await final.entered;
    expect(server.requests.filter(row => row.request.method === 'thread/resume')).toEqual(held.requests);
    expect(server.requests.filter(row => row.request.method === 'thread/start')).toEqual([]);
    if (removed) await f.removeWorkspace();
    final.release();
    if (removed) {
      expect(await outcome).toMatchObject({ message: expect.stringContaining('Workspace registration was removed') });
      expect(acknowledged).not.toHaveBeenCalled();
      expect(server.requests.filter(row => ['thread/start', 'session/submissionIntent', 'inbound/queue'].includes(row.request.method))).toEqual([]);
      expect(server.loaded.size).toBe(0);
    } else {
      const create = await server.waitFor('thread/start', 1);
      expect(create.params).toMatchObject({ settings: { cwd: f.root }, submission: { host_authority: f.lists.at(-1) } });
      server.reply(create);
      const session = await creating;
      expect(acknowledged).toHaveBeenCalledTimes(1);
      expect(session).toMatchObject({ id: 'G', node: 'node-G' });
      attaching = port.attach(session); void attaching.catch(() => {});
      const attached = await server.waitFor('thread/resume', 7);
      expect(attached.params).toEqual({threadId:'conversation-G'});
      expect(server.requests.filter(row => row.request.method === 'inbound/queue')).toEqual([]);
      server.reply(attached);
      await attaching;
      await port.send(session, draft, [], () => {});
      expect(server.requests.filter(row => row.request.method === 'inbound/queue')).toHaveLength(1);
      expect(server.requests.filter(row => row.request.method === 'session/submissionIntent')).toEqual([]);
      expect([...server.loaded]).toEqual(['G']);
      expect(server.claims().map(target => target.session_id)).toEqual(['G']);
      expect(server.requests.filter(row => row.request.method === 'thread/start')).toHaveLength(1);
    }
    expect(server.client.getSnapshot().uncertain).toEqual([]);
  } finally {
    final?.release(); server.client.disconnect();
    await Promise.allSettled([...(held?.openings ?? []), ...(creating ? [creating] : []), ...(attaching ? [attaching] : [])]);
  }
});

it('revocation fences first submission while a confirmed Session remains attachable from history', async () => {
  const server = new Server(); await server.connect();
  const f = realHost(server); const acknowledged = vi.fn();
  try {
    server.held.add('thread/start');
    const port = firstSubmitPort(server.client, f.host, () => true, () => () => {});
    const creating = port.create({ workspaceId: await f.workspaceId(), text: 'task', files: [] }, acknowledged);
    const request = await server.waitFor('thread/start', 1);
    await f.removeWorkspace();
    server.reply(request);
    const session = await creating;
    expect(acknowledged).toHaveBeenCalledTimes(1);
    await expect(port.attach(session)).rejects.toThrow('Workspace registration was removed before attachment.');
    expect(server.requests.filter(row => ['thread/resume', 'inbound/queue'].includes(row.request.method))).toHaveLength(0);
    await server.client.attach(session.id, session.node);
    expect(server.requests.filter(row => row.request.method === 'thread/resume')).toHaveLength(1);
    expect(f.classifyLocations).not.toHaveBeenCalled();
  } finally { server.client.disconnect(); }
});

it('with six held attachments, Host authority replacement retires final submission-intent admission', async () => {
  const server = new Server(); await server.connect();
  const f = realHost(server);
  let held: Awaited<ReturnType<typeof holdSixAttachments>> | undefined;
  let final: ReturnType<RealHost['holdList']> | undefined;
  let submitting: Promise<unknown> | undefined;
  try {
    held = await holdSixAttachments(server);
    final = f.holdList(f.calls() + 2);
    const port = firstSubmitPort(server.client, f.host, () => true, () => () => {}, true);
    submitting = port.readExisting!('A');
    const refused = submitting.catch(error => error);
    await final.entered;
    const initial = f.lists.at(-1);
    expect(f.classifyLocations).not.toHaveBeenCalled();
    f.replaceHost();
    final.release();
    expect(await refused).toBeInstanceOf(RequestNotDispatched);
    expect(f.lists.at(-1)).not.toBe(initial);
    expect(f.accepted).toHaveBeenCalledTimes(2);
    expect(server.requests.filter(row => row.request.method === 'session/settings')).toHaveLength(held.settingsCount);
    expect(server.requests.filter(row => row.request.method === 'thread/resume')).toEqual(held.requests);
    expect(server.requests.filter(row => ['session/submissionIntent', 'inbound/queue'].includes(row.request.method))).toHaveLength(0);
    expect(server.loaded.size).toBe(0);
    expect(server.client.getSnapshot().uncertain).toEqual([]);
  } finally {
    final?.release();
    server.client.disconnect();
    await Promise.allSettled([...(held?.openings ?? []), ...(submitting ? [submitting] : [])]);
  }
});
