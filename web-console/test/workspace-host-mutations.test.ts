// @vitest-environment node
import { afterEach, expect, it, vi } from 'vitest';
import { createServer } from 'node:http';
import { createHash, randomUUID } from 'node:crypto';
import { SETTINGS_CHUNK_BODY } from '../shared/workspaces/settings-upload';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { LocalWorkspaceHost } from '../host/workspaces';
import { workspaceHandler } from '../host/http';
import { WorkspaceAuthority } from '../src/workspaces/authority';
import { WorkspaceHostError, type WorkspaceAuthorityScope } from '../shared/workspaces/host';
import { HttpWorkspaceHost } from '../src/workspaces/http-host';
import { workspaceRequest, type ClientWorkspace } from '../host/workspace-picker';

vi.mock('../host/workspace-picker', () => ({ workspaceRequest: vi.fn() }));

const directories: string[] = [];
afterEach(() => { vi.unstubAllGlobals(); vi.mocked(workspaceRequest).mockReset(); directories.splice(0).forEach(path => rmSync(path, { recursive: true, force: true })); });
function fixture(endpoint = 'ws://localhost:8080/') {
  const directory = mkdtempSync(join(tmpdir(), 'workspace-mutations-')); directories.push(directory);
  const rows = new Map<string, ClientWorkspace>(['a', 'b'].map(id => {
    const path = join(directory, id);
    mkdirSync(path);
    return [id, { id, path, display_name: id, template_eligible: true, identity: { device: '1', inode: String(id === 'a' ? 1 : 2) } }];
  }));
  vi.mocked(workspaceRequest).mockImplementation(async (_endpoint, _credential, input) => {
    const request = input as { operation: string; workspace_id?: string; path?: string };
    switch (request.operation) {
      case 'list-workspaces': return [...rows.values()];
      case 'remove': rows.delete(request.workspace_id!); return null;
      case 'register': {
        const row = { id: 'restored', path: request.path!, display_name: 'Registered', template_eligible: true, identity: { device: '1', inode: '3' } };
        rows.set(row.id, row);
        return row;
      }
      default: throw new Error(`Unexpected workspace operation ${request.operation}`);
    }
  });
  const config = { endpoint, productHostToken: 'private', metadataFile: join(directory, 'preferences.json') };
  writeFileSync(config.metadataFile, '[]');
  return { config, directory, host: new LocalWorkspaceHost(config) };
}
function metadata(file: string) {
  const { ino, mtimeNs, ctimeNs } = statSync(file, { bigint: true });
  return { contents: readFileSync(file, 'utf8'), ino, mtimeNs, ctimeNs };
}
function gate() { let resolve!: () => void; const promise = new Promise<void>(done => { resolve = done; }); return { promise, resolve }; }

it('selection commits before Send and a delayed older choice cannot overwrite it', async () => {
  const f = fixture(), scope = await f.host.listWorkspaces(), [a, b] = scope.workspaces;
  const client = '11111111-1111-4111-8111-111111111111';
  await f.host.selectWorkspace(scope, b.id, { client, sequence: 2 });
  const committed = metadata(f.config.metadataFile);
  await f.host.selectWorkspace(scope, a.id, { client, sequence: 1 });
  expect((await f.host.listWorkspaces()).preferredWorkspace).toBe(b.id);
  expect(metadata(f.config.metadataFile)).toEqual(committed);
  await expect(f.host.selectWorkspace(scope, a.id, { client: '', sequence: 3 })).rejects.toThrow('Invalid');
  await expect(f.host.selectWorkspace({ ...scope, authorityId: 'retired' }, a.id, { client, sequence: 3 })).rejects.toMatchObject({ kind: 'authority_replaced' });
  expect(metadata(f.config.metadataFile)).toEqual(committed);
  await f.host.removeWorkspace(scope, b.id);
  expect((await f.host.listWorkspaces()).preferredWorkspace).toBeUndefined();
  await f.host.close();
});

it('round trips a machine directory cursor and revision failure through the HTTP host', async () => {
  const { host } = fixture(), server = createServer(workspaceHandler(host));
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  try {
    const address = server.address();
    if (!address || typeof address === 'string') throw new Error('Missing Host address');
    const origin = `http://127.0.0.1:${address.port}`;
    vi.stubGlobal('location', { href: origin, origin });
    const browser = new HttpWorkspaceHost(), scope = await host.listWorkspaces();
    const path = '/unregistered', filter = 'proj';
    vi.mocked(workspaceRequest).mockResolvedValueOnce({ path, home: '/', breadcrumbs: ['/', path], entries: [], hidden_count: 0, next_cursor: 'rev:project:1' });
    const page = await browser.listClientDirectory(scope, path, filter);
    expect(page.next_cursor).toBe('rev:project:1');
    vi.mocked(workspaceRequest).mockRejectedValueOnce(new WorkspaceHostError('Directory changed', 'changed'));
    await expect(browser.listClientDirectory(scope, path, filter, undefined, page.next_cursor)).rejects.toMatchObject({ kind: 'changed' });
    expect(vi.mocked(workspaceRequest).mock.lastCall?.[2]).toEqual({ operation: 'list-directory', path, filter, cursor: 'rev:project:1' });
  } finally {
    server.close();
    await host.close();
  }
});

it('streams escaped workspace mutations to the picker and keeps ordinary HTTP controls at 64 KiB', async () => {
  const f = fixture(), server = createServer(workspaceHandler(f.host));
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing Host address');
  const origin = `http://127.0.0.1:${address.port}`;
  vi.stubGlobal('location', { href: origin, origin });
  const upload_id = randomUUID(), chunks: Buffer[] = [];
  const registrations = vi.mocked(workspaceRequest).getMockImplementation()!;
  let begin: Record<string, unknown> | undefined;
  let commits = 0, aborts = 0, failChunk = false;
  vi.mocked(workspaceRequest).mockImplementation(async (...args) => {
    const request = args[2];
    switch (request.operation) {
      case 'begin-settings': begin = request; return { upload_id };
      case 'write-settings-chunk': {
        if (failChunk) throw new WorkspaceHostError('Rejected chunk', 'invalid');
        expect(request.upload_id).toBe(upload_id);
        expect(request.offset).toBe(Buffer.concat(chunks).length);
        chunks.push(Buffer.from(String(request.data), 'base64'));
        return null;
      }
      case 'commit-settings':
        expect(request).toMatchObject({ upload_id, workspace_id: 'a', resource_transfer: false });
        commits++; return { revision: 'committed' };
      case 'abort-settings': aborts++; return null;
      case 'read-settings': return { workspace: { revision: 'committed' } };
      default: return registrations(...args);
    }
  });
  const post = (method: string, body: string) => fetch(`${origin}/product-host/${method}`, {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body,
  });
  try {
    const browser = new HttpWorkspaceHost(), endpoint = f.config.endpoint;
    const mutation = { kind: 'agent' as const, name: 'boundary', authored: { description: 'Large edit', instructions: '\u0001'.repeat(65_536) } };
    const operation = { kind: 'write' as const, expected_revision: 'before', mutation };
    await expect(browser.configureWorkspace('a', endpoint, operation)).resolves.toMatchObject({
      kind: 'write', commit: { acknowledgement: { revision: 'committed' }, reread: { status: 'observed' } },
    });
    const bytes = Buffer.concat(chunks);
    expect(begin).toMatchObject({ workspace_id: 'a', expected_revision: 'before', byte_length: bytes.length,
      sha256: createHash('sha256').update(bytes).digest('hex') });
    expect(JSON.parse(bytes.toString())).toEqual(mutation);
    expect(chunks.map(chunk => chunk.length)).toEqual([...Array(6).fill(65_536), bytes.length % 65_536]);
    expect(aborts).toBe(0);
    failChunk = true;
    await expect(browser.configureWorkspace('a', endpoint, operation)).rejects.toMatchObject({ kind: 'invalid', uncertain: false });
    expect(aborts).toBe(1);
    expect(commits).toBe(1);
    const read = JSON.stringify({ id: 'a', endpoint, operation: { kind: 'read' } }).padEnd(65_536);
    expect((await post('configuration', read)).status).toBe(200);
    expect((await post('configuration', `${read} `)).status).toBe(400);
    const chunk = JSON.stringify({ upload_id, offset: Number.MAX_SAFE_INTEGER, data: Buffer.alloc(65_536).toString('base64') });
    expect(chunk.length).toBe(SETTINGS_CHUNK_BODY);
    expect((await (await post('configuration-write', chunk)).json()).message).toContain('Rejected chunk');
    expect((await (await post('configuration-write', `${chunk} `)).json()).message).toContain('Host request too large');
    expect((await post('configuration', JSON.stringify({ id: 'a', endpoint, operation: { ...operation, mutation: { kind: 'skill_delete', name: 'small' } } }))).status).toBe(400);
  } finally {
    server.closeAllConnections(); await new Promise<void>(resolve => server.close(() => resolve()));
    await f.host.close();
  }
});

it('reports a lost HTTP commit acknowledgement without replaying the upload', async () => {
  const origin = 'http://localhost';
  vi.stubGlobal('location', { href: origin, origin });
  const operations: string[] = [];
  vi.stubGlobal('fetch', async (url: string) => {
    const method = new URL(url).pathname.split('/').pop()!;
    operations.push(method);
    if (method === 'configuration-begin') return Response.json({ upload_id: randomUUID(), directory: '/a' });
    if (method === 'configuration-commit') throw new TypeError('connection lost');
    return Response.json(null);
  });
  await expect(new HttpWorkspaceHost().configureWorkspace('a', 'ws://localhost', {
    kind: 'write', expected_revision: 'before', mutation: { kind: 'skill_delete', name: 'old' },
  })).rejects.toMatchObject({ uncertain: true });
  expect(operations).toEqual(['configuration-begin', 'configuration-write', 'configuration-commit', 'configuration-abort']);
});

it('the HTTP selection carrier persists the preference and stays alive during page unload', async () => {
  const f = fixture(), server = createServer(workspaceHandler(f.host));
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing Host address');
  const origin = `http://127.0.0.1:${address.port}`;
  vi.stubGlobal('location', { href: origin, origin });
  const fetcher = globalThis.fetch, requests: RequestInit[] = [];
  vi.stubGlobal('fetch', (input: RequestInfo | URL, init: RequestInit) => { requests.push(init); return fetcher(input, init); });
  try {
    const browser = new HttpWorkspaceHost(), catalog = await browser.listWorkspaces(), id = catalog.workspaces[0].id;
    await browser.selectWorkspace(catalog, id, { client: '11111111-1111-4111-8111-111111111111', sequence: 1 });
    expect(requests.at(-1)?.keepalive).toBe(true);
    expect((await browser.listWorkspaces()).preferredWorkspace).toBe(id);
    await f.host.close();
    const restarted = new LocalWorkspaceHost({ ...f.config, endpoint: 'ws://localhost:9090/' });
    expect((await restarted.listWorkspaces()).preferredWorkspace).toBe(id);
    await restarted.close();
  } finally { server.closeAllConnections(); await new Promise<void>(resolve => server.close(() => resolve())); }
});

it('a gated A-scoped HTTP remove cannot write replacement B with the same persistent Workspace ID', async () => {
  const f = fixture(), authority = new WorkspaceAuthority(f.host), observation = await authority.observe();
  const id = observation.catalog.workspaces[0].id;
  let handler = workspaceHandler(f.host);
  const arrived = gate(), execute = gate();
  const server = createServer(async (request, response) => { arrived.resolve(); await execute.promise; await handler(request, response); });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing Host address');
  const origin = `http://127.0.0.1:${address.port}`;
  vi.stubGlobal('location', { href: origin, origin });
  try {
    expect(observation.current()).toBe(true);
    const request = new HttpWorkspaceHost().removeWorkspace(observation.scope, id).then(() => undefined, error => error);
    await arrived.promise;
    const replacement = new LocalWorkspaceHost(f.config), baseline = await replacement.listWorkspaces();
    expect(baseline.authorityId).not.toBe(observation.scope.authorityId);
    expect(baseline.workspaces.map(row => row.id)).toContain(id);
    handler = workspaceHandler(replacement);
    const before = metadata(f.config.metadataFile);
    expect(observation.current()).toBe(true);
    execute.resolve();
    const failure = await request;
    expect((await replacement.listWorkspaces()).workspaces).toEqual(baseline.workspaces);
    expect(metadata(f.config.metadataFile)).toEqual(before);
    expect(failure).toBeInstanceOf(WorkspaceHostError);
    expect(failure).toMatchObject({ kind: 'authority_replaced', uncertain: false });
    await new HttpWorkspaceHost().removeWorkspace({ authorityId: baseline.authorityId, endpoint: baseline.endpoint }, id);
    expect((await replacement.listWorkspaces()).workspaces.map(row => row.id)).not.toContain(id);
    expect(JSON.parse(readFileSync(f.config.metadataFile, 'utf8'))).not.toContainEqual(expect.objectContaining({ id }));
  } finally {
    execute.resolve(); server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  }
});

it.each(['register', 'rename', 'reorder', 'remove'] as const)('%s shares the Host scope precondition and current scope commits', async method => {
  const f = fixture(), scope = await f.host.listWorkspaces(), id = scope.workspaces[0].id;
  if (method === 'register') await f.host.removeWorkspace(scope, id);
  const replacement = new LocalWorkspaceHost(f.config), baseline = await replacement.listWorkspaces();
  const mutation = (expected: WorkspaceAuthorityScope) => {
    switch (method) {
      case 'register': return replacement.registerClientWorkspace(expected, join(f.directory, id));
      case 'rename': return replacement.renameWorkspace(expected, id, 'renamed');
      case 'reorder': return replacement.reorderWorkspace(expected, id);
      case 'remove': return replacement.removeWorkspace(expected, id);
    }
  };
  const before = metadata(f.config.metadataFile);
  const failure = await mutation(scope).then(() => undefined, error => error);
  expect((await replacement.listWorkspaces()).workspaces).toEqual(baseline.workspaces);
  expect(metadata(f.config.metadataFile)).toEqual(before);
  expect(failure).toMatchObject({ kind: 'authority_replaced', uncertain: false });
  await mutation(baseline);
  expect((await replacement.listWorkspaces()).workspaces).not.toEqual(baseline.workspaces);
});

it.each(['different', 'equivalent'] as const)('mutation scope compares %s normalized endpoints', async kind => {
  const f = fixture('ws://LOCALHOST:80'), baseline = await f.host.listWorkspaces();
  const scope = { authorityId: baseline.authorityId, endpoint: kind === 'different' ? 'ws://localhost:81/' : 'ws://localhost/./' };
  const before = metadata(f.config.metadataFile), id = baseline.workspaces[0].id;
  if (kind === 'different') {
    await expect(f.host.removeWorkspace(scope, id)).rejects.toMatchObject({ kind: 'authority_replaced', uncertain: false });
    expect((await f.host.listWorkspaces()).workspaces).toEqual(baseline.workspaces);
    expect(metadata(f.config.metadataFile)).toEqual(before);
  } else {
    await f.host.removeWorkspace(scope, id);
    expect((await f.host.listWorkspaces()).workspaces.map(row => row.id)).not.toContain(id);
  }
});

it.each([
  ['register-workspace', { path: '/a' }], ['rename', { id: 'W', displayName: 'renamed' }],
  ['reorder', { id: 'W' }], ['remove', { id: 'W' }],
  ['select', { id: 'W', intent: { client: '11111111-1111-4111-8111-111111111111', sequence: 1 } }],
] as const)('HTTP %s refuses missing or malformed scope before calling the Host', async (method, params) => {
  const f = fixture(), call = vi.spyOn(f.host, method === 'register-workspace' ? 'registerClientWorkspace' : `${method}Workspace`);
  const server = createServer(workspaceHandler(f.host));
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing Host address');
  const before = metadata(f.config.metadataFile);
  try {
    for (const scope of [undefined, null, [], {}, { authorityId: '', endpoint: f.config.endpoint }, { authorityId: 'A', endpoint: 'invalid' }]) {
      const response = await fetch(`http://127.0.0.1:${address.port}/product-host/${method}`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ...params, scope }),
      });
      expect(response.status).toBe(400);
      expect((await response.json()).message).toContain('Expected Product Host scope');
    }
    expect(call).not.toHaveBeenCalled(); expect(metadata(f.config.metadataFile)).toEqual(before);
  } finally { server.closeAllConnections(); await new Promise<void>(resolve => server.close(() => resolve())); }
});

it('keeps creation identity across Host restarts and restricts mutations to the captured authority', async () => {
  const f = fixture();
  const operationId = randomUUID(), revision = 'reviewed';
  const parent = { path: '/client/workspaces', identity: { device: '2', inode: '99' } };
  const browser = new HttpWorkspaceHost();
  const created: ClientWorkspace = {
    id: 'copy', display_name: 'Copy', path: '/client/workspaces/copy', identity: { device: '1', inode: '4' },
    operation_id: operationId, template_eligible: false, source_workspace_id: 'a', source_name: 'Alpha',
  };
  const rows: ClientWorkspace[] = [{ ...created, id: 'a', path: '/client/alpha', display_name: 'Alpha', template_eligible: true,
    operation_id: undefined, source_workspace_id: undefined, source_name: undefined }];
  let caller: unknown;
  vi.mocked(workspaceRequest).mockImplementation(async (_endpoint, _credential, request) => {
    switch (request.operation) {
      case 'list-workspaces': return [...rows];
      case 'inspect-template': return { files: ['AGENTS.md'], revision };
      case 'set-template-eligibility':
        expect(request).toMatchObject({ workspace_id: 'copy', eligible: true, revision });
        created.template_eligible = true;
        return null;
      case 'create-managed-workspace':
        expect(request).toMatchObject({ parent, operation_id: operationId, source_workspace_id: 'a', display_name: 'Copy', revision });
        caller = request.caller;
        rows.push(created);
        throw new WorkspaceHostError('Reply lost', 'unavailable', true);
      case 'lookup-managed-workspace':
        expect(request.caller).toEqual(caller);
        expect(request.operation_id).toEqual(operationId);
        return { status: 'created', id: created.id };
      case 'delete-managed-workspace':
        expect(request.workspace_id).toBe('copy');
        rows.pop();
        return null;
      default: throw new Error('Unexpected native request');
    }
  });
  let host = f.host;
  const server = createServer((req, res) => workspaceHandler(host)(req, res));
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing Host address');
  const origin = `http://127.0.0.1:${address.port}`;
  vi.stubGlobal('location', { href: origin, origin });
  try {
    const before = await browser.listWorkspaces();
    expect(await browser.inspectTemplate(before, 'a')).toEqual({ files: ['AGENTS.md'], revision });
    await expect(browser.createManagedWorkspace(before, { parent, operationId, sourceId: 'a', displayName: 'Copy', revision }))
      .rejects.toMatchObject({ uncertain: true });
    expect(caller).toBeTypeOf('string');
    await host.close();
    host = new LocalWorkspaceHost(f.config);
    const scope = await browser.listWorkspaces();
    expect(scope.workspaces[1]).toMatchObject({
      managed: { operationId, sourceId: 'a', sourceName: 'Alpha' }, templateEligible: false,
    });
    await expect(browser.deleteManagedWorkspace(before, 'copy')).rejects.toMatchObject({ kind: 'authority_replaced' });
    expect(await browser.lookupManagedWorkspace(scope, operationId)).toEqual({ status: 'created', id: 'copy' });
    await browser.setTemplateEligibility(scope, 'copy', true, revision);
    expect((await browser.listWorkspaces()).workspaces[1].templateEligible).toBe(true);
    await browser.deleteManagedWorkspace(scope, 'copy');
    expect((await browser.listWorkspaces()).workspaces.map(row => row.id)).toEqual(['a']);
  } finally {
    await host.close();
    server.closeAllConnections();
    await new Promise<void>(resolve => server.close(() => resolve()));
  }
});
