// @vitest-environment node
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, it, vi } from 'vitest';
import { LocalWorkspaceHost } from '../host/workspaces.ts';
import { workspaceRequest } from '../host/workspace-picker.ts';
import { WorkspaceHostError } from '../shared/workspaces/host';

vi.mock('../host/workspace-picker.ts', () => ({ workspaceRequest: vi.fn() }));

it('uses Client paths and keeps a settings write on its workspace across selection changes', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-client-workspace-host-'));
  const endpoint = 'ws://127.0.0.1:8922';
  const metadataFile = join(directory, 'workspaces.json');
  writeFileSync(metadataFile, JSON.stringify([{ id: 'legacy', root: '/server/old' }]));
  const host = new LocalWorkspaceHost({ endpoint, metadataFile, productHostToken: 'private' });
  let notifyDispatch!: (request: Record<string, unknown>) => void;
  const dispatched = new Promise<Record<string, unknown>>(resolve => { notifyDispatch = resolve; });
  let releaseWrite!: () => void;
  const release = new Promise<void>(resolve => { releaseWrite = resolve; });
  const a = { id: 'workspace-a', path: '/client/A', display_name: 'A' };
  const b = { id: 'workspace-b', path: '/client/B', display_name: 'B' };
  vi.mocked(workspaceRequest).mockImplementation(async (_endpoint, _credential, input) => {
    const request = input as { operation: string; workspace_id?: string; path?: string };
    switch (request.operation) {
      case 'list-workspaces': return [a, b];
      case 'browse-info': return { home: '/client', cwd: '/client', roots: ['/'], capabilities: ['connection'] };
      case 'list-directory': return { path: request.path, home: '/client', breadcrumbs: ['/'], entries: [], hidden_count: 0, truncated: false };
      case 'read-settings': return { workspace: { revision: request.workspace_id } };
      case 'begin-settings': return { upload_id: 'pending' };
      case 'write-settings-chunk': return null;
      case 'commit-settings': notifyDispatch(request); await release; return { revision: 'saved' };
      default: throw new Error(`Unexpected workspace operation ${request.operation}`);
    }
  });
  try {
    const scope = await host.listWorkspaces();
    expect(scope.workspaces.map(row => row.displayPath)).toEqual([a.path, b.path]);
    expect(JSON.parse(readFileSync(metadataFile, 'utf8'))).toEqual([]);
    expect((await host.workspaceBrowseInfo(scope)).home).toBe('/client');
    expect((await host.listClientDirectory(scope, '/arbitrary/client/path')).path).toBe('/arbitrary/client/path');
    const saved = host.configureWorkspace(a.id, endpoint, {
      kind: 'write', expected_revision: 'original', mutation: { kind: 'config', mutation: { unit: 'native_tools', authored: { read: 'direct' } } },
    });
    const request = await Promise.race([dispatched, saved.then(() => { throw new Error('write completed before dispatch'); })]);
    await host.selectWorkspace(scope, b.id, { client: '00000000-0000-4000-8000-000000000001', sequence: 1 });
    releaseWrite();
    expect(request.workspace_id).toBe(a.id);
    expect(await saved).toMatchObject({ kind: 'write', commit: { acknowledgement: { target: { directory: a.path }, revision: 'saved' }, reread: { status: 'observed', projection: { workspace: { revision: a.id } } } } });
    expect((await host.listWorkspaces()).preferredWorkspace).toBe(b.id);
  } finally {
    releaseWrite();
    await host.close();
    rmSync(directory, { force: true, recursive: true });
  }
});

it('refreshes uncertain removal, preserves the pending row, and only retries on request', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-client-workspace-host-'));
  const host = new LocalWorkspaceHost({ endpoint: 'ws://127.0.0.1:8922', metadataFile: join(directory, 'workspaces.json'), productHostToken: 'private' });
  const row = { id: 'workspace-a', path: '/client/A', display_name: 'A' };
  const uncertain = new WorkspaceHostError('Removal receipt lost', 'unavailable', true);
  const operations: string[] = [];
  let state: 'active' | 'pending' | 'removed' = 'active';
  vi.mocked(workspaceRequest).mockImplementation(async (_endpoint, _credential, input) => {
    const request = input as { operation: string; workspace_id?: string };
    operations.push(request.operation);
    if (request.operation === 'list-workspaces') {
      return state === 'removed' ? [] : [{ ...row, removing: state === 'pending' }];
    }
    expect(request).toEqual({ operation: 'remove', workspace_id: row.id });
    state = state === 'active' ? 'pending' : 'removed';
    throw uncertain;
  });
  try {
    const scope = await host.listWorkspaces();
    await expect(host.removeWorkspace(scope, row.id)).rejects.toBe(uncertain);
    expect(operations).toEqual(['list-workspaces', 'remove', 'list-workspaces']);
    expect((await host.listWorkspaces()).workspaces).toMatchObject([{ id: row.id, removing: true }]);
    await expect(host.removeWorkspace(scope, row.id)).resolves.toBeUndefined();
    expect(operations.filter(operation => operation === 'remove')).toHaveLength(2);
    expect((await host.listWorkspaces()).workspaces).toEqual([]);
  } finally {
    await host.close();
    rmSync(directory, { force: true, recursive: true });
  }
});

it.each([
  ['create-directory', 'close'],
  ['commit-settings', 'close'],
  ['commit-settings', 'abort'],
])('reports a lost %s acknowledgement after %s without replaying the request', async (operation, event) => {
  const { workspaceRequest: exchange } = await vi.importActual<typeof import('../host/workspace-picker.ts')>('../host/workspace-picker.ts');
  const controller = new AbortController();
  const dispatched = vi.fn();
  class ClosingSocket extends EventTarget {
    static readonly OPEN = 1;
    readyState = 0;
    constructor() {
      super();
      queueMicrotask(() => { this.readyState = ClosingSocket.OPEN; this.dispatchEvent(new Event('open')); });
    }
    send(payload: string) {
      dispatched(JSON.parse(payload));
      queueMicrotask(() => {
        if (event === 'abort') controller.abort();
        else this.dispatchEvent(new Event('close'));
      });
    }
    close() {}
  }
  vi.stubGlobal('WebSocket', ClosingSocket);
  try {
    await expect(exchange('ws://127.0.0.1:8922/', 'private', { operation }, controller.signal))
      .rejects.toMatchObject({ uncertain: true });
    expect(dispatched.mock.calls.map(([frame]) => frame)).toEqual(event === 'abort'
      ? [{ id: 1, request: { operation } }, { cancel: 1 }]
      : [{ id: 1, request: { operation } }]);
  } finally { vi.unstubAllGlobals(); }
});

it('reuses the management connection and cancels one request while another completes', async () => {
  const { workspaceRequest: exchange } = await vi.importActual<typeof import('../host/workspace-picker.ts')>('../host/workspace-picker.ts');
  const lifetime = new AbortController(), older = new AbortController();
  const sockets: Socket[] = [];
  class Socket extends EventTarget {
    static readonly OPEN = 1;
    readyState = 0;
    readonly sent: unknown[] = [];
    readonly close = vi.fn();
    constructor() { super(); sockets.push(this); }
    send(payload: string) { this.sent.push(JSON.parse(payload)); }
    open() { this.readyState = Socket.OPEN; this.dispatchEvent(new Event('open')); }
    reply(id: number, value: string) {
      this.dispatchEvent(new MessageEvent('message', { data: JSON.stringify({ id, result: { Ok: value } }) }));
    }
  }
  vi.stubGlobal('WebSocket', Socket);
  try {
    const call = (path: string, signal: AbortSignal) => exchange('ws://127.0.0.1:8922/', 'private',
      { operation: 'list-directory', path }, signal, lifetime.signal);
    const cancelled = expect(call('/older', older.signal)).rejects.toMatchObject({ name: 'AbortError' });
    const current = call('/current', lifetime.signal);
    expect(sockets).toHaveLength(1);
    const [socket] = sockets;
    socket.open();
    older.abort();
    socket.reply(2, '/current');
    socket.reply(1, '/older');
    await cancelled;
    await expect(current).resolves.toBe('/current');
    expect(socket.sent).toEqual([
      { id: 1, request: { operation: 'list-directory', path: '/older' } },
      { id: 2, request: { operation: 'list-directory', path: '/current' } },
      { cancel: 1 },
    ]);
    expect(socket.close).not.toHaveBeenCalled();
    lifetime.abort();
    expect(socket.close).toHaveBeenCalledOnce();
  } finally { lifetime.abort(); vi.unstubAllGlobals(); }
});
