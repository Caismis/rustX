#!/usr/bin/env node
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { spawn, execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { join, resolve } from 'node:path';
import { homedir } from 'node:os';
import { startDogfood } from '../../../web-console/test/e2e/dogfood-server.ts';
import { connectRemote, returnHome } from '../../../web-console/test/e2e/shell-actions.ts';

const require = (await import('node:module')).createRequire(new URL('../../../web-console/package.json', import.meta.url));
const { chromium, expect } = require('@playwright/test');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const webConsole = join(root, 'web-console');
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

function usage() {
  console.error('Usage: verify-web.mjs run <send-message> [--evidence <dir>]');
  process.exit(2);
}

async function waitFor(check, label, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value) return value;
    } catch (error) { last = error; }
    await sleep(100);
  }
  throw new Error(`${label} did not become ready (${last ? String(last) : 'deadline exceeded'})`);
}

async function freePort() {
  const server = createServer();
  await new Promise((resolveListen, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolveListen);
  });
  const { port } = server.address();
  await new Promise(resolveClose => server.close(resolveClose));
  return port;
}

function chromeExecutable() {
  if (process.env.RUSTX_CHROME_EXECUTABLE) return process.env.RUSTX_CHROME_EXECUTABLE;
  const candidates = [
    '/opt/google/chrome/chrome',
    join(homedir(), '.local/bin/google-chrome'),
    '/usr/bin/google-chrome-stable',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium-browser',
    '/usr/bin/chromium',
  ];
  const found = candidates.find(path => existsSync(path));
  if (found) return found;
  try {
    const discovered = execFileSync('sh', ['-lc', 'command -v google-chrome || command -v chromium || command -v chromium-browser'], { encoding: 'utf8' }).trim().split('\n')[0];
    return discovered || undefined;
  } catch { return undefined; }
}

async function launchBrowser(evidence) {
  if (process.env.RUSTX_BROWSER_WS_ENDPOINT) {
    const browser = await chromium.connect(process.env.RUSTX_BROWSER_WS_ENDPOINT);
    return { browser, owned: false, mode: `connected ${process.env.RUSTX_BROWSER_WS_ENDPOINT}` };
  }
  const executablePath = chromeExecutable();
  if (!executablePath) throw new Error('No Chrome/Chromium executable found. Set RUSTX_CHROME_EXECUTABLE or RUSTX_BROWSER_WS_ENDPOINT.');
  const browser = await chromium.launch({ executablePath, headless: true });
  writeFileSync(join(evidence, 'browser.json'), JSON.stringify({ mode: 'launched local Chrome/Chromium', executablePath }, null, 2));
  return { browser, owned: true, mode: `launched ${executablePath}` };
}

async function startPreview(fixture, evidence) {
  const port = await freePort();
  const vite = join(webConsole, 'node_modules/vite/bin/vite.js');
  const child = spawn(process.execPath, [vite, 'preview', '--host', '127.0.0.1', '--port', String(port), '--strictPort'], {
    cwd: webConsole,
    env: { ...process.env, RUSTX_WORKSPACE_HOST_CONFIG: fixture.hostConfigFile },
    detached: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  child.stdout.on('data', chunk => { output = (output + chunk).slice(-16_384); });
  child.stderr.on('data', chunk => { output = (output + chunk).slice(-16_384); });
  const exited = new Promise(resolveExit => child.once('exit', code => resolveExit(code)));
  const url = `http://127.0.0.1:${port}`;
  try {
    await waitFor(async () => {
      if (child.exitCode !== null) throw new Error(`preview exited ${child.exitCode}: ${output}`);
      const response = await fetch(url, { signal: AbortSignal.timeout(1000) });
      return response.ok;
    }, 'Vite preview');
  } catch (error) {
    writeFileSync(join(evidence, 'preview-error.log',), `${String(error)}\n${output}`);
    try { process.kill(-child.pid, 'SIGTERM'); } catch { child.kill('SIGTERM'); }
    throw error;
  }
  writeFileSync(join(evidence, 'preview.log'), output);
  return { url, port, pid: child.pid, async stop() {
    if (child.exitCode !== null) return;
    try { process.kill(-child.pid, 'SIGTERM'); } catch { child.kill('SIGTERM'); }
    const winner = await Promise.race([exited, sleep(5000).then(() => 'timeout')]);
    if (winner === 'timeout') {
      try { process.kill(-child.pid, 'SIGKILL'); } catch { child.kill('SIGKILL'); }
      await Promise.race([exited, sleep(2000)]);
    }
  } };
}

async function capture(page, evidence, name) {
  await page.screenshot({ path: join(evidence, `${name}.png`), fullPage: true });
  writeFileSync(join(evidence, `${name}.aria.txt`), await page.locator('body').ariaSnapshot());
}

async function seedNamedSession(fixture) {
  const { AppServerHost } = await import('../../../tui/src/app-server/host.ts');
  const remote = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
  try {
    const session = await remote.createSession({ cwd: fixture.workspaceA });
    // A manual native name suppresses the independent automatic Title model
    // request. That keeps this proof focused on the user-driven send path.
    await remote.renameSession(session.session.id, 'Verification smoke');
    return session.session.id;
  } finally { await remote.shutdown(); }
}

async function durableHistoryEvidence(fixture, sessionId, evidence) {
  const { AppServerHost } = await import('../../../tui/src/app-server/host.ts');
  const remote = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
  try {
    const session = await remote.readSession(sessionId);
    const result = await remote.client.call('session/history', {
      session_id: sessionId,
      node_id: session.active_node,
      at: { type: 'latest' },
      limit: 32,
    }, 'session_history');
    writeFileSync(join(evidence, 'durable-history.json'), JSON.stringify(result, null, 2));
    return JSON.stringify(result).includes('Completed fork answer');
  } finally { await remote.shutdown(); }
}

async function runSendMessage(evidence) {
  mkdirSync(evidence, { recursive: true });
  const required = {
    runtimeBinary: join(root, 'target/debug/rustx'),
    webBuild: join(webConsole, 'dist/index.html'),
    vite: join(webConsole, 'node_modules/vite/bin/vite.js'),
  };
  const missing = Object.entries(required).filter(([, path]) => !existsSync(path));
  if (missing.length) throw new Error(`Verification prerequisites missing: ${missing.map(([name, path]) => `${name}=${path}`).join(', ')}. Run cargo build --bins, pnpm --dir web-console install --frozen-lockfile, and pnpm --dir web-console build.`);

  const fixture = await startDogfood('web_fork_feedback');
  let preview, browserHandle, page, passed = false;
  const cleanupErrors = [];
  try {
    // The preview owns the Product Host while this recipe runs, just as the
    // documented manual dogfooding launcher does.
    await fixture.workspaceHost.stop();
    preview = await startPreview(fixture, evidence);
    browserHandle = await launchBrowser(evidence);
    const context = await browserHandle.browser.newContext({ viewport: { width: 1440, height: 1000 }, locale: 'en-US' });
    page = await context.newPage();
    const pageErrors = [];
    page.on('pageerror', error => pageErrors.push(error.message));
    await page.goto(preview.url);
    const doctor = {
      url: preview.url,
      endpoint: fixture.endpoint,
      runtimeBinary: required.runtimeBinary,
      webBuild: required.webBuild,
      browser: browserHandle.mode,
      indexReachable: true,
    };
    writeFileSync(join(evidence, 'launch.json'), JSON.stringify({ ...doctor, workspaceA: fixture.workspaceA, workspaceB: fixture.workspaceB, scenario: 'web_fork_feedback' }, null, 2));
    writeFileSync(join(evidence, 'doctor.json'), JSON.stringify(doctor, null, 2));

    const sessionId = await seedNamedSession(fixture);
    await connectRemote(page, fixture.endpoint, fixture.token);
    await page.getByRole('button', { name: 'View options', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Refresh list', exact: true }).click();
    await page.locator(`button[data-session-id="${sessionId}"]`).click();
    await expect(page.locator(`button[data-session-id="${sessionId}"]`)).toHaveAttribute('aria-current', 'page');
    await capture(page, evidence, '01-opened-session');
    const composer = page.getByRole('textbox', { name: 'Message', exact: true });
    await expect(composer).toBeEnabled({ timeout: 30_000 });
    await composer.fill('Fork source');
    await capture(page, evidence, '02-before-send');
    await composer.press('Enter');
    await expect(page.getByLabel('Canonical conversation').getByText('Completed fork answer.', { exact: true })).toBeVisible({ timeout: 30_000 });
    await capture(page, evidence, '03-answer-visible');
    if (!await durableHistoryEvidence(fixture, sessionId, evidence)) throw new Error('Durable history does not contain the settled answer.');

    await returnHome(page);
    await page.locator(`button[data-session-id="${sessionId}"]`).click();
    await expect(page.getByLabel('Canonical conversation').getByText('Completed fork answer.', { exact: true })).toBeVisible({ timeout: 30_000 });
    await capture(page, evidence, '04-reopened-history');
    writeFileSync(join(evidence, 'proof.json'), JSON.stringify({
      feature: 'send-message',
      sessionId,
      userVisibleResult: 'Completed fork answer',
      durableHistoryContainsResult: true,
      proofArtifacts: ['01-opened-session.png', '02-before-send.png', '03-answer-visible.png', '04-reopened-history.png', 'durable-history.json'],
    }, null, 2));
    if (pageErrors.length) throw new Error(`Browser page errors: ${pageErrors.join('\n')}`);
    passed = true;
  } finally {
    if (browserHandle?.owned) {
      try { await browserHandle.browser.close(); } catch (error) { cleanupErrors.push(error); }
    } else if (page) {
      try { await page.context().close(); } catch (error) { cleanupErrors.push(error); }
    }
    if (preview) {
      try { await preview.stop(); } catch (error) { cleanupErrors.push(error); }
    }
    try {
      const report = await fixture.stop(true);
      writeFileSync(join(evidence, 'provider-report.json'), JSON.stringify(report, null, 2));
    } catch (error) { cleanupErrors.push(error); }
  }
  if (!existsSync(join(evidence, 'proof.json'))) throw new Error(`Evidence missing after cleanup: ${join(evidence, 'proof.json')}`);
  if (cleanupErrors.length) throw new Error(`Cleanup failed: ${cleanupErrors.map(String).join('\n')}`);
  if (!passed) throw new Error('Feature proof did not complete.');
  console.log(JSON.stringify({ ok: true, evidence }, null, 2));
}

const [, , command, feature, ...rest] = process.argv;
if (command !== 'run' || feature !== 'send-message') usage();
const evidenceFlag = rest.indexOf('--evidence');
const evidence = resolve(evidenceFlag >= 0 ? rest[evidenceFlag + 1] : join(root, '.verification-evidence', `verify-rustx-web-${Date.now()}`));
await runSendMessage(evidence);
