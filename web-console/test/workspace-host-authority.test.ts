
import { capabilities as nativeCapabilities } from './fixture';
// @vitest-environment node
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { mkdtempSync, mkdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AppServerTransport } from '../../tui/src/app-server/transport.ts';
import { cfg3Source } from './cfg3-data';
import { LocalWorkspaceHost } from '../host/workspaces';
import { workspaceRequest } from '../host/workspace-picker';

vi.mock('../host/workspace-picker', () => ({ workspaceRequest: vi.fn() }));

interface ObservedRequest { id: string | number; method: string; params: unknown }
const native = vi.hoisted(() => {
  const state = {
    requests: [] as ObservedRequest[],
    waiters: [] as (() => void)[],
    connects: 0,
    transport: undefined as FakeTransport | undefined,
  };
  class FakeTransport implements AppServerTransport {
    readonly closed = undefined;
    private listeners = new Set<(record: unknown) => void>();
    describe() { return 'fake'; }
    send(message: unknown) {
      const request = message as ObservedRequest;
      state.requests.push(request);
      for (const waiter of state.waiters.splice(0)) waiter();
      if (request.method === 'initialize') queueMicrotask(() => this.deliver({ jsonrpc: '2.0', id: request.id, result: { type: 'initialized', authority_id: 'fixture-app-server-authority', protocol_version: 103, capabilities: nativeCapabilities } }));
      return Promise.resolve();
    }
    onMessage(listener: (record: unknown) => void) { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; }
    onClose() { return () => {}; }
    close() {}
    deliver(record: unknown) { for (const listener of [...this.listeners]) listener(record); }
  }
  return { state, FakeTransport };
});
vi.mock('../../tui/src/app-server/websocket-transport.ts', () => ({
  WebSocketTransport: { connect: async () => { native.state.connects++; native.state.transport = new native.FakeTransport(); return native.state.transport; } },
}));

const directories: string[] = [];
afterEach(() => { directories.splice(0).forEach(path => rmSync(path, { force: true, recursive: true })); });
beforeEach(() => { native.state.requests.length = 0; native.state.waiters.length = 0; native.state.connects = 0; native.state.transport = undefined; });
function fixture() {
  const directory = mkdtempSync(join(tmpdir(), 'workspace-authority-')); directories.push(directory);
  const a = join(directory, 'A'); mkdirSync(a);
  const config = { endpoint: 'ws://127.0.0.1:8080/', transportToken: 'transport-token', productHostToken: 'private', metadataFile: join(directory, 'preferences.json') };
  let removed = false;
  let failRead = false;
  const writes: { workspace_id?: string }[] = [];
  const waiters: (() => void)[] = [];
  let finishWrite!: () => void;
  const release = new Promise<void>(resolve => { finishWrite = resolve; });
  vi.mocked(workspaceRequest).mockImplementation(async (_endpoint, _, input) => {
    const request = input as { operation: string; workspace_id?: string };
    switch (request.operation) {
      case 'list-workspaces': return removed ? [] : [{ id: 'a', path: a, display_name: 'Alpha' }];
      case 'remove': removed = true; return null;
      case 'begin-settings': return { upload_id: 'pending' };
      case 'write-settings-chunk': return null;
      case 'commit-settings':
        writes.push(request);
        for (const wake of waiters.splice(0)) wake();
        await release;
        return { revision: 'workspace-1' };
      case 'read-settings':
        if (failRead) throw new Error('native reread failed');
        return cfg3Source();
      default: throw new Error(`Unexpected workspace operation ${request.operation}`);
    }
  });
  const waitForWrite = async () => {
    if (!writes.length) await new Promise<void>(resolve => waiters.push(resolve));
  };
  return { cwd: a, host: new LocalWorkspaceHost(config), endpoint: config.endpoint, writes, finishWrite, waitForWrite, failReread: () => { failRead = true; } };
}
async function awaitMethod(method: string, count = 1) {
  while (native.state.requests.filter(request => request.method === method).length < count) await new Promise<void>(resolve => native.state.waiters.push(resolve));
  return native.state.requests.filter(request => request.method === method);
}
const tick = () => new Promise<void>(resolve => setImmediate(resolve));
const write = { kind: 'write' as const, expected_revision: 'workspace-1', mutation: { kind: 'config' as const, mutation: { unit: 'native_tools' as const, authored: { read: 'direct' } as const } } };
it('an in-flight settings write completes before removal', async () => {
  const { host, cwd, endpoint, writes, waitForWrite, finishWrite } = fixture();
  const scope = await host.listWorkspaces();
  const [alpha] = scope.workspaces;
  const configuration = host.configureWorkspace(alpha.id, endpoint, write);
  await waitForWrite();
  let removed = false;
  const removal = host.removeWorkspace(scope, alpha.id).then(() => { removed = true; });
  await tick();
  expect(removed).toBe(false);
  finishWrite();
  await expect(configuration).resolves.toEqual({
    kind: 'write', commit: {
      acknowledgement: { target: { kind: 'workspace', directory: cwd }, revision: 'workspace-1' },
      reread: { status: 'observed', projection: cfg3Source() },
    },
  });
  await removal;
  expect((await host.listWorkspaces()).workspaces).toEqual([]);
  expect(writes).toMatchObject([{ workspace_id: alpha.id }]);
  expect(native.state.requests).toEqual([]);
});

it('removal fences a queued settings write before it reaches the Server', async () => {
  const { host, endpoint, writes } = fixture();
  const scope = await host.listWorkspaces();
  const [alpha] = scope.workspaces;
  const removal = host.removeWorkspace(scope, alpha.id);
  const configuration = host.configureWorkspace(alpha.id, endpoint, write);
  const rejected = expect(configuration).rejects.toMatchObject({ kind: 'workspace_unavailable' });
  await removal;
  await rejected;
  expect(writes).toEqual([]);
});

it('a confirmed write keeps its acknowledgement when the post-write reread fails', async () => {
  const { host, cwd, endpoint, writes, failReread, finishWrite } = fixture();
  const [alpha] = (await host.listWorkspaces()).workspaces;
  failReread();
  finishWrite();
  await expect(host.configureWorkspace(alpha.id, endpoint, write)).resolves.toEqual({
    kind: 'write', commit: {
      acknowledgement: { target: { kind: 'workspace', directory: cwd }, revision: 'workspace-1' },
      reread: { status: 'failed', error: 'native reread failed' },
    },
  });
  expect(writes).toMatchObject([{ workspace_id: alpha.id }]);
});

it('queued removal validates the Host only when its workspace lane executes', async () => {
  const { host, endpoint, waitForWrite, finishWrite } = fixture();
  const scope = await host.listWorkspaces();
  const [alpha] = scope.workspaces;
  const configuration = host.configureWorkspace(alpha.id, endpoint, write);
  await waitForWrite();
  let settled = false;
  const removal = host.removeWorkspace({ authorityId: 'retired-host', endpoint }, alpha.id)
    .catch(error => { settled = true; return error; });
  await tick();
  expect(settled).toBe(false);
  finishWrite();
  await configuration;
  expect(await removal).toMatchObject({ kind: 'authority_replaced', uncertain: false });
  expect((await host.listWorkspaces()).workspaces).toEqual(scope.workspaces);
});

it('relays that the App Server lacks model connection testing for the Workspace', async () => {
  const { host, endpoint } = fixture();
  const [workspace] = (await host.listWorkspaces()).workspaces;
  const operation = host.configureWorkspace(workspace.id, endpoint, {
    kind: 'model_probe', model: 'fixture/native', source: { user_revision: 'user-1', workspace_revision: 'workspace-1' },
  });
  const [request] = await awaitMethod('model/probe');
  native.state.transport!.deliver({ jsonrpc: '2.0', id: request.id, error: { code: -32601, message: 'Method not found' } });
  await expect(operation).rejects.toMatchObject({ kind: 'model_probe_unsupported', uncertain: false });
});

it('MCP probes hold the authorized registration lane until native cleanup acknowledges',async()=>{
  const {host,cwd,endpoint}=fixture();
  const [alpha]=(await host.listWorkspaces()).workspaces;
  const operation=host.configureWorkspace(alpha.id,endpoint,{kind:'mcp_probe',id:'exa',expected_revision:'mcp-revision'});
  const [request]=await awaitMethod('mcp/probe');
  expect(request.params).toEqual({target:{kind:'workspace',directory:cwd},id:'exa',expected_revision:'mcp-revision'});
  let removed=false;
  const removal=host.removeWorkspace(await host.listWorkspaces(),alpha.id).then(()=>{removed=true;});
  await tick();expect(removed).toBe(false);
  const result={id:'exa',revision:'mcp-revision',outcome:'reachable' as const};
  native.state.transport!.deliver({jsonrpc:'2.0',id:request.id,result:{type:'mcp_probe',result}});
  await expect(operation).resolves.toEqual({kind:'mcp_probe',result});
  await removal;expect(removed).toBe(true);
  expect(native.state.requests.some(request=>request.method==='configuration/sourceWrite')).toBe(false);
});
it('revoked registrations cannot start queued MCP probes',async()=>{
  const {host,endpoint}=fixture();const [alpha]=(await host.listWorkspaces()).workspaces;
  const removal=host.removeWorkspace(await host.listWorkspaces(),alpha.id);
  const operation=host.configureWorkspace(alpha.id,endpoint,{kind:'mcp_probe',id:'exa',expected_revision:'mcp-revision'});
  const rejected = expect(operation).rejects.toMatchObject({ kind: 'workspace_unavailable' });
  await removal; await rejected;
  expect(native.state.requests).toHaveLength(0);
});
