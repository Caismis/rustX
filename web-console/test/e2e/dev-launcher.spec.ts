import { nativeBinary } from './native-binary';
import { chooseWorkspace, openConnectionSettings, returnHome } from './shell-actions';
import { test, expect } from '@playwright/test';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Launcher } from '../../../dev/src/launcher.ts';
import { parseArguments } from '../../../dev/src/arguments.ts';
import { spawnOwned } from '../../../dev/src/process.ts';
import { BROWSER_SESSION_HEADER, BROWSER_SESSION_STORAGE } from '../../shared/browser-session';
import { selectCossOption } from './coss-select';

test('development launcher serves the Web carrier and registers its initial Client Workspace', { tag: '@smoke' }, async ({ page }) => {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-dev-browser-'));
  const root = fileURLToPath(new URL('../../../', import.meta.url));
  const workspace = join(directory, 'workspace with spaces'); mkdirSync(workspace);
  const nested = join(workspace, 'unauthorized descendant'); mkdirSync(nested);
  const settings = join(directory, 'rustx.toml'); writeFileSync(settings, `[agent.model]
model = "local/local-model"
[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:1/v1"
api_key = "launcher-test-unused"
[models."local/local-model"]
provider = "local"
id = "local-model"
context_window = 128000
max_output_tokens = 4096
capabilities = { input_modalities = ["text"], output_modalities = ["text"] }
compat = { chat_reasoning_replay = "omit" }
`);
  const marker = join(workspace, 'user-owned'); writeFileSync(marker, 'keep');
  const pids: number[] = [];
  const launcher = new Launcher(root, (spec, exited, ownerShutdown) => {
    const child = spawnOwned(spec, exited, ownerShutdown); pids.push(child.pid!); return child;
  });
  let scratch: string | undefined;
  try {
    const ready = await launcher.start(parseArguments(['web', '--binary', nativeBinary, '--no-open', '--port', '0', '--app-server-port', '0', '--config', settings,
      '--runtime-root', join(directory, 'runtime'), '--workspace', workspace], root));
    expect(ready).toBeDefined();
    if (!ready) throw new Error(`Launcher failed: ${await launcher.done}`);
    scratch = dirname(ready.tokenFile);
    const token = readFileSync(ready.tokenFile, 'utf8');
    const launchToken = new URL(ready.url).searchParams.get('token')!;
    expect(launchToken).not.toBe(token);
    // Real native admission: browser credentials cannot enter the v9 transport.
    await new Promise<void>((resolve, reject) => {
      const socket = new WebSocket(ready.endpoint, ['rustx.app-server.v110', `rustx-token.${btoa(launchToken!).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'')}`]);
      socket.onopen = () => { socket.close(); reject(new Error('Browser token admitted by native App Server')); };
      socket.onerror = () => resolve();
    });
    const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
    const websockets: string[] = []; page.on('websocket', socket => websockets.push(socket.url()));
    await page.goto(ready.url);
    const clean = new URL('/', ready.url).href;
    await expect(page).toHaveURL(clean);
    await expect(page.getByLabel('WebSocket endpoint')).toHaveCount(0);
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expect(page.getByRole('region', { name: 'Connection recovery' })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Select Workspace workspace with spaces' })).toBeVisible();
    await page.screenshot({ path: test.info().outputPath('local-managed.png') });
    const proof = await page.evaluate(key => sessionStorage.getItem(key), BROWSER_SESSION_STORAGE);
    expect(proof).toMatch(/^[A-Za-z0-9_-]{43}$/); expect([token, launchToken]).not.toContain(proof);
    await new Promise<void>((resolve, reject) => {
      const socket = new WebSocket(ready.endpoint, ['rustx.app-server.v110', `rustx-token.${btoa(proof!).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'')}`]);
      socket.onopen = () => { socket.close(); reject(new Error('Browser session proof admitted by native App Server')); };
      socket.onerror = () => resolve();
    });
    const headers = { [BROWSER_SESSION_HEADER]: proof! };
    const bootstrap = await page.request.get(`${clean}__rustx/bootstrap`, { headers });
    expect(bootstrap.headers()['cache-control']).toBe('no-store');
    expect(await bootstrap.json()).toEqual({ connectionMode: 'local', appServerEndpoint: ready.endpoint, appServerTransportToken: token });
    const catalog = await (await page.request.post(`${clean}product-host/list`, { headers, data: {} })).json();
    expect(catalog.endpoint).toBe(ready.endpoint);
    expect(catalog.workspaces.map((row: { displayPath: string }) => row.displayPath)).toEqual([workspace]);
    const classified = await (await page.request.post(`${clean}product-host/classify`, { headers, data: { endpoint: ready.endpoint, cwds: [workspace, nested, directory] } })).json();
    expect(classified.map((row: { authorized: boolean }) => row.authorized)).toEqual([true, false, false]);
    expect((await page.request.post(`${clean}product-host/register-workspace`, { headers, data: { path: nested } })).status()).toBe(400);
    expect(await page.evaluate(() => JSON.stringify({ local: { ...localStorage }, session: { ...sessionStorage } }))).not.toContain(token);
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    await expect(page.getByRole('tablist', { name: 'Settings pages' }).getByRole('tab', { name: 'Agent', exact: true })).toHaveAttribute('aria-selected', 'true');
    await openConnectionSettings(page);
    await expect(page.getByLabel('Connection mode')).toHaveAttribute('data-value', 'local');
    await selectCossOption(page.getByLabel('Connection mode'), 'remote');
    await expect(page.getByText('Active mode: Local', { exact: true })).toBeVisible();
    await expect(page.locator('.connection-status')).toHaveText('Connected');
    expect(websockets.length).toBeGreaterThan(0);
    expect(websockets.every(url => url.startsWith(`ws://127.0.0.1:${new URL(clean).port}/`))).toBe(true);
    expect(websockets.some(url => new URL(url).port === new URL(ready.endpoint).port)).toBe(false);
    await page.getByLabel('WebSocket endpoint').fill('ws://user:password@127.0.0.1:1/');
    await page.getByLabel('Access token').fill(token);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(page.locator('[data-toast][data-foreground]').filter({ hasText: 'no credentials' })).toBeVisible();
    await page.getByLabel('WebSocket endpoint').fill(ready.endpoint);
    await page.getByLabel('Access token').fill(launchToken);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(page.locator('[data-toast][data-foreground]').filter({ hasText: 'Connection failed.' })).toBeVisible();
    await page.getByText('Connection details', { exact: true }).click();
    await expect(page.locator('details[open]').filter({ hasText: 'WebSocket' })).toBeVisible();
    await expect(page.getByLabel('Connection mode')).toHaveAttribute('data-value', 'remote');
    await page.getByLabel('Access token').fill(token);
    await page.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(page.locator('.connection-status')).toHaveText('Connected');
    await page.screenshot({ path: test.info().outputPath('remote-settings.png') });
    expect(await page.evaluate(() => JSON.stringify({ local: { ...localStorage }, session: { ...sessionStorage } }))).not.toContain(token);
    await page.route('**/__rustx/bootstrap', route => route.fulfill({ status: 503, body: 'Unavailable' }));
    await selectCossOption(page.getByLabel('Connection mode'), 'local');
    await expect(page.locator('[data-toast][data-foreground]').filter({ hasText: 'No local managed connection' })).toBeVisible();
    await expect(page.getByLabel('Connection mode')).toHaveAttribute('data-value', 'local');
    await expect(page.locator('.connection-status')).toHaveText('Connected');
    await expect(page.getByText('Active mode: Remote server', { exact: true })).toBeVisible();
    await page.unroute('**/__rustx/bootstrap');
    await page.route('**/__rustx/bootstrap', route => route.fulfill({ json: { connectionMode: 'local', appServerEndpoint: ready.endpoint, appServerTransportToken: launchToken } }));
    await selectCossOption(page.getByLabel('Connection mode'), 'local');
    await expect(page.locator('[data-toast][data-foreground]').filter({ hasText: 'No local managed connection' })).toBeVisible();
    await page.getByText('Connection details', { exact: true }).click();
    await expect(page.locator('details[open]').filter({ hasText: 'WebSocket' })).toBeVisible();
    await expect(page.getByLabel('Connection mode')).toHaveAttribute('data-value', 'local');
    await expect(page.getByText('Active mode: Local', { exact: true })).toHaveCount(0);
    await expect(page.locator('.connection-status')).toHaveText('Disconnected');
    await returnHome(page);
    await page.getByRole('button', { name: 'Show details', exact: true }).click();
    await expect(page.getByRole('tablist', { name: 'Settings pages' }).getByRole('tab', { name: 'Advanced', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByRole('region', { name: 'Connection Settings' })).toBeVisible();
    await page.unroute('**/__rustx/bootstrap');
    await page.getByRole('region', { name: 'Connection Settings' }).getByRole('button', { name: 'Reconnect', exact: true }).click();
    await expect(page.locator('.connection-status')).toHaveText('Connected');
    await returnHome(page);
    expect(await page.evaluate(() => indexedDB.databases())).toEqual([]);
    expect(await page.evaluate(() => document.cookie)).not.toContain('rustx-browser');
    expect(await page.context().cookies(clean)).toEqual([]);
    expect(await page.evaluate(() => Object.keys(sessionStorage))).toEqual([BROWSER_SESSION_STORAGE]);
    await chooseWorkspace(page, 'workspace with spaces');
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEnabled();
    expect(await page.evaluate(key => sessionStorage.getItem(key), BROWSER_SESSION_STORAGE)).toBe(proof);
    await page.reload();
    await expect(page).toHaveURL(clean);
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEnabled();
    expect(await page.evaluate(key => sessionStorage.getItem(key), BROWSER_SESSION_STORAGE)).toBe(proof);
    expect(await page.evaluate(() => JSON.stringify({ local: { ...localStorage }, session: { ...sessionStorage } }))).not.toContain(launchToken);
    expect(await page.evaluate(() => JSON.stringify({ local: { ...localStorage }, session: { ...sessionStorage } }))).not.toContain(token);
    expect(errors).toEqual([]);
    expect(pids).toHaveLength(2);
    expect(await launcher.settle(130)).toBe(130);
    for (const pid of pids) expect(() => process.kill(pid, 0)).toThrow();
    expect(existsSync(scratch)).toBe(false);
    expect(readFileSync(marker, 'utf8')).toBe('keep');
    expect(existsSync(join(directory, 'runtime'))).toBe(true);
  } finally {
    await launcher.settle(1);
    if (scratch) expect(existsSync(scratch)).toBe(false);
    rmSync(directory, { recursive: true, force: true });
  }
});

test('a restart on the same fixed origin rejects the old browser session and ignores stale navigation hints', async ({ page }) => {
  const directory = mkdtempSync(join(tmpdir(), 'rustx-dev-origin-'));
  const root = fileURLToPath(new URL('../../../', import.meta.url));
  const first = join(directory, 'first workspace'), second = join(directory, 'second workspace');
  mkdirSync(first); mkdirSync(second);
  const settings = join(directory, 'rustx.toml'); writeFileSync(settings, `[agent.model]
model = "local/local-model"
[providers.local]
protocol = "openai_chat_completions"
base_url = "http://127.0.0.1:1/v1"
api_key = "launcher-test-unused"
[models."local/local-model"]
provider = "local"
id = "local-model"
context_window = 128000
max_output_tokens = 4096
capabilities = { input_modalities = ["text"], output_modalities = ["text"] }
`);
  const start = async (workspace: string, ports: string[]) => {
    const launcher = new Launcher(root, spawnOwned, join(directory, 'state'));
    const ready = await launcher.start(parseArguments(['web', '--binary', nativeBinary, '--no-open', '--config', settings, '--runtime-root', join(directory, 'runtime'),
      '--workspace', workspace, ...ports], root));
    if (!ready) throw new Error(`Launcher failed: ${await launcher.done}`);
    return { launcher, ready };
  };
  const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
  let a: Awaited<ReturnType<typeof start>> | undefined, b: Awaited<ReturnType<typeof start>> | undefined;
  try {
    a = await start(first, ['--port', '0', '--app-server-port', '0']);
    const origin = new URL(a.ready.url).origin, endpoint = a.ready.endpoint;
    await page.goto(a.ready.url);
    await chooseWorkspace(page, 'first workspace');
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEnabled();
    const staleProof = await page.evaluate(key => sessionStorage.getItem(key), BROWSER_SESSION_STORAGE);
    expect(staleProof).toBeTruthy();
    const staleSession = 'ses_018f0000-0000-7000-8000-000000000001';
    await page.evaluate(({ endpoint, staleSession }) => localStorage.setItem('rustx-console-view-v3', JSON.stringify({
      endpoint, openViews: [staleSession], route: { kind: 'session', sessionId: staleSession },
    })), { endpoint, staleSession });
    // Leave the tab's storage in place while taking its Vite client offline.
    await page.goto('about:blank');
    expect(await a.launcher.settle(130)).toBe(130);
    a = undefined;

    b = await start(second, ['--port', new URL(origin).port, '--app-server-port', new URL(endpoint).port]);
    expect(new URL(b.ready.url).origin).toBe(origin);
    expect(b.ready.endpoint).toBe(endpoint);
    expect((await page.request.get(`${origin}/__rustx/bootstrap`, { headers: { [BROWSER_SESSION_HEADER]: staleProof! } })).status()).toBe(401);
    await page.goto(origin);
    await expect(page.getByText('Reopen the startup URL printed by the rustX launcher.')).toBeVisible();
    await expect(page.getByText('SyntaxError')).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Reconnect now' })).toBeVisible();

    await page.goto(b.ready.url);
    await expect(page).toHaveURL(`${origin}/`);
    expect(await page.evaluate(key => sessionStorage.getItem(key), BROWSER_SESSION_STORAGE)).not.toBe(staleProof);
    await expect(page.getByRole('button', { name: 'Select Workspace second workspace' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Select Workspace first workspace' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Choose Workspace' })).toContainText('second workspace');
    await expect(page.getByText(staleSession)).toHaveCount(0);
    await chooseWorkspace(page, 'second workspace');
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toBeEnabled();
    expect(errors).toEqual([]);
  } finally {
    await a?.launcher.settle(1);
    await b?.launcher.settle(1);
    rmSync(directory, { recursive: true, force: true });
  }
});
