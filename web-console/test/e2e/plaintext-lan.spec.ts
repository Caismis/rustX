import { chooseWorkspace } from './shell-actions';
import { expect, test } from '@playwright/test';
import { mkdtempSync, mkdirSync, writeFileSync, existsSync, rmSync, statSync } from 'node:fs';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Launcher } from '../../../dev/src/launcher.ts';
import { parseArguments } from '../../../dev/src/arguments.ts';
import { spawnOwned } from '../../../dev/src/process.ts';

/** A real non-loopback IPv4 interface; loopback stays a secure context. */
function lanAddress() {
  for (const addresses of Object.values(networkInterfaces())) for (const address of addresses ?? []) {
    if (address.family === 'IPv4' && !address.internal && !address.address.startsWith('169.254.')) return address.address;
  }
  return undefined;
}

test('a plaintext LAN origin starts the Web console and carries uploads and archives through the Web origin', async ({ page }) => {
  const address = lanAddress();
  test.skip(address === undefined, 'No non-loopback IPv4 interface is available');
  const directory = mkdtempSync(join(tmpdir(), 'rustx-lan-origin-'));
  const root = fileURLToPath(new URL('../../../', import.meta.url));
  const workspace = join(directory, 'lan workspace'); mkdirSync(workspace);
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
  const launcher = new Launcher(root, (spec, exited, ownerShutdown) => spawnOwned(spec, exited, ownerShutdown));
  let scratch: string | undefined;
  try {
    const ready = await launcher.start(parseArguments(['web', '--no-open', '--host', '0.0.0.0', '--port', '0', '--app-server-port', '0',
      '--config', settings, '--runtime-root', join(directory, 'runtime'), '--workspace', workspace], root));
    if (!ready) throw new Error(`Launcher failed: ${await launcher.done}`);
    scratch = dirname(ready.tokenFile);
    const port = new URL(ready.url).port;
    const origin = `http://${address}:${port}`;
    const launchToken = new URL(ready.url).searchParams.get('token')!;

    const errors: string[] = []; page.on('pageerror', error => errors.push(error.message));
    const sockets: string[] = []; page.on('websocket', socket => sockets.push(socket.url()));

    await page.goto(`${origin}/?token=${launchToken}`);
    await expect(page).toHaveURL(`${origin}/`);
    // The whole premise: Chromium withholds randomUUID and subtle here.
    expect(await page.evaluate(() => isSecureContext)).toBe(false);
    await expect(page.getByRole('button', { name: 'Select Workspace lan workspace' })).toBeVisible();
    expect(errors).toEqual([]);
    expect(sockets.length).toBeGreaterThan(0);
    expect(sockets.every(url => new URL(url).host === `${address}:${port}`)).toBe(true);

    await chooseWorkspace(page, 'lan workspace');
    const message = page.getByRole('textbox', { name: 'Message', exact: true });
    await expect(message).toBeEnabled();

    await page.getByLabel('Attach files').setInputFiles({ name: 'lan-note.txt', mimeType: 'text/plain', buffer: Buffer.from('carried by the Web origin') });
    await expect(page.locator('[data-attachment-state=ready]')).toBeVisible();
    await message.fill('Carry this attachment through the Web origin');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    const uploads = () => sockets.filter(url => new URL(url).pathname.startsWith('/session-upload/'));
    await expect.poll(() => uploads().length).toBe(1);
    expect(new URL(uploads()[0]!).host).toBe(`${address}:${port}`);

    // The unreachable provider fails the turn; a busy Session refuses export.
    await expect(page.locator('[data-turn-error]')).toBeVisible({ timeout: 30_000 });
    const download = page.waitForEvent('download', { timeout: 30_000 });
    await page.getByRole('button', { name: 'Session actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Export', exact: true }).click();
    const archive = await download;
    expect(new URL(archive.url()).origin).toBe(origin);
    expect(new URL(archive.url()).pathname).toMatch(/^\/session-archive\/[A-Za-z0-9_-]{43}$/);
    // A capability is single-use: the browser download itself proves the relay streamed it.
    expect(await archive.failure()).toBeNull();
    const saved = join(directory, 'lan-archive.zip');
    await archive.saveAs(saved);
    expect(statSync(saved).size).toBeGreaterThan(0);

    expect(errors).toEqual([]);
    expect(sockets.every(url => new URL(url).host === `${address}:${port}`)).toBe(true);
  } finally {
    await launcher.settle(1);
    if (scratch) expect(existsSync(scratch)).toBe(false);
    rmSync(directory, { recursive: true, force: true });
  }
});
