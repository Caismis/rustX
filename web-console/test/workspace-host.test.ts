// @vitest-environment node
import { afterEach, expect, it } from 'vitest';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { workspaceHandler } from '../host/http';
import { LocalWorkspaceHost } from '../host/workspaces';
import { FixtureWorkspaceHost } from './fixture-workspace-host';

const directories: string[] = [];
afterEach(() => { directories.splice(0).forEach(path => rmSync(path, { force: true, recursive: true })); });
function fixture(endpoint = 'ws://127.0.0.1:8080/') {
  const directory = mkdtempSync(join(tmpdir(), 'workspace-host-')); directories.push(directory);
  const a = join(directory, 'A'), b = join(directory, 'B');
  mkdirSync(a); mkdirSync(b);
  const config = { endpoint, metadataFile: join(directory, 'preferences.json'),
    registrations: [{ id: 'a', cwd: a, displayName: 'Alpha' }, { id: 'b', cwd: b, displayName: 'Beta' }] };
  return { config, a, b, host: new FixtureWorkspaceHost(config), endpoint };
}

it('groups exact Server-registered paths and persists presentation preferences', async () => {
  const { host, config, a, b, endpoint } = fixture();
  const scope = await host.listWorkspaces();
  const [alpha, beta] = scope.workspaces;
  expect(await host.classifyLocations([a, b, `${a}/descendant`], endpoint)).toEqual([
    { authorized: true, workspaceId: alpha.id }, { authorized: true, workspaceId: beta.id }, { authorized: false, reason: 'denied' },
  ]);
  await host.renameWorkspace(scope, alpha.id, 'Renamed');
  await host.reorderWorkspace(scope, beta.id, alpha.id);
  expect((await new FixtureWorkspaceHost(config).listWorkspaces()).workspaces.map(row => row.displayName)).toEqual(['Beta', 'Renamed']);
  expect(readFileSync(config.metadataFile, 'utf8')).not.toMatch(/path|cwd|root|session|config/i);
  await host.removeWorkspace(scope, alpha.id);
  expect(await host.classifyLocations([a, b], endpoint)).toEqual([{ authorized: false, reason: 'denied' }, { authorized: true, workspaceId: beta.id }]);
  await expect(host.resolveWorkspace(alpha.id, endpoint)).rejects.toMatchObject({ kind: 'workspace_unavailable' });
  expect(await host.resolveWorkspace(beta.id, endpoint)).toEqual({ cwd: b });
});

it('drops legacy Host metadata and takes registrations from the Server', async () => {
  const { config, a, b } = fixture();
  writeFileSync(config.metadataFile, JSON.stringify([
    { id: 'a', root: b, displayName: 'Legacy Root' },
    { id: 'b', folder: { root: a }, displayName: 'Legacy Folder' },
    { id: 'missing', displayName: 'Removed' },
  ]));
  const host = new FixtureWorkspaceHost(config);
  expect((await host.listWorkspaces()).workspaces).toMatchObject([
    { id: 'a', displayName: 'Alpha', displayPath: a }, { id: 'b', displayName: 'Beta', displayPath: b },
  ]);
  expect(JSON.parse(readFileSync(config.metadataFile, 'utf8'))).toEqual([{ id: 'missing', displayName: 'Removed' }]);
});

it('disables browsing without the private management credential', async () => {
  const { config } = fixture();
  const host = new LocalWorkspaceHost(config);
  const catalog = await host.listWorkspaces();
  expect(catalog.workspaceManagement).toBeUndefined();
  expect(catalog.workspaces).toEqual([]);
  await expect(host.workspaceBrowseInfo(catalog)).rejects.toMatchObject({ kind: 'unavailable' });
});

it('accepts equivalent endpoints and refuses a different process', async () => {
  const { host, a } = fixture('ws://LOCALHOST:80');
  const [workspace] = (await host.listWorkspaces()).workspaces;
  expect(await host.resolveWorkspace(workspace.id, 'ws://localhost/')).toEqual({ cwd: a });
  await expect(host.resolveWorkspace(workspace.id, 'ws://localhost:81/')).rejects.toThrow('different rustX process');
});

it('the HTTP carrier rejects cross-origin calls and preserves Host replacement errors', async () => {
  const { host, a, endpoint } = fixture();
  const server = createServer(workspaceHandler(host));
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Missing fixture HTTP address');
  const url = `http://127.0.0.1:${address.port}/product-host`;
  try {
    const response = await fetch(`${url}/classify`, { method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ cwds: [a], endpoint, authorityId: 'retired-host' }) });
    expect(response.status).toBe(400);
    expect((await response.json()).kind).toBe('authority_replaced');
    const foreign = await fetch(`${url}/list`, { method: 'POST', headers: { 'Content-Type': 'application/json', Origin: 'https://foreign.example' }, body: '{}' });
    expect(foreign.status).toBe(400);
  } finally {
    await host.close();
    await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
  }
});
