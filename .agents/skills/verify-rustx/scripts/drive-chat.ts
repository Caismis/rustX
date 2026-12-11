#!/usr/bin/env -S node --experimental-transform-types
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { createRequire } from 'node:module';

const repoRoot = resolve(import.meta.dirname, '../../../..');
const webRequire = createRequire(resolve(repoRoot, 'web-console/package.json'));
const { chromium } = webRequire('@playwright/test') as typeof import('@playwright/test');

function parseArgs(argv: string[]) {
  let statePath: string | undefined;
  let evidenceDir: string | undefined;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--state' && argv[i + 1]) statePath = resolve(argv[++i]);
    else if (argv[i] === '--evidence-dir' && argv[i + 1]) evidenceDir = resolve(argv[++i]);
  }
  if (!statePath) throw new Error('Usage: drive-chat.ts --state <path/to/state.json> [--evidence-dir <dir>]');
  return { statePath, evidenceDir };
}

async function openBrowser() {
  if (process.env.RUSTX_BROWSER_WS_ENDPOINT) {
    return chromium.connect(process.env.RUSTX_BROWSER_WS_ENDPOINT);
  }
  const executablePath = process.env.RUSTX_CHROME_BIN ?? '/usr/bin/google-chrome';
  if (existsSync(executablePath)) {
    return chromium.launch({ executablePath, headless: true, args: ['--no-sandbox'] });
  }
  return chromium.launch({ headless: true });
}

const { statePath, evidenceDir: requestedEvidence } = parseArgs(process.argv.slice(2));
const state = JSON.parse(readFileSync(statePath, 'utf8'));
const evidenceDir = requestedEvidence ?? resolve(repoRoot, 'artifacts/verify-rustx', state.runId);
mkdirSync(evidenceDir, { recursive: true });

const token = readFileSync(state.tokenFile, 'utf8').trim();
const browser = await openBrowser();
const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, locale: 'en-US' });
await context.addInitScript(() => {
  localStorage.setItem('rustx-locale-v1', 'en');
});
await context.tracing.start({ screenshots: true, snapshots: true });

const page = await context.newPage();
const consoleErrors: string[] = [];
page.on('pageerror', err => consoleErrors.push(`pageerror: ${err.message}`));
page.on('console', msg => { if (msg.type() === 'error') consoleErrors.push(`console.error: ${msg.text()}`); });

const steps: { step: string; detail: string }[] = [];

try {
  await page.goto(state.webUrl, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('[data-harness-frame]', { timeout: 20_000 });
  steps.push({ step: 'open-ui', detail: `loaded ${state.webUrl}` });

  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('region', { name: 'Settings', exact: true });
  await settings.waitFor({ state: 'visible', timeout: 15_000 });
  const advancedTab = page.getByRole('tablist', { name: 'Settings pages', exact: true }).getByRole('tab', { name: 'Advanced', exact: true });
  await advancedTab.click();
  const connRegion = settings.getByRole('region', { name: 'Connection Settings', exact: true });
  if (!(await connRegion.isVisible())) {
    await settings.getByRole('button', { name: 'Connection', exact: true }).click();
    await connRegion.waitFor({ state: 'visible', timeout: 10_000 });
  }
  const mode = page.getByLabel('Connection mode');
  if (!(await mode.textContent())?.includes('Remote')) {
    await mode.click();
    await page.getByRole('option', { name: /Remote/ }).click();
  }
  await page.getByLabel('WebSocket endpoint').fill(state.endpoint);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await page.locator('.connection-status', { hasText: 'Connected' }).waitFor({ state: 'visible', timeout: 15_000 });
  steps.push({ step: 'connect-remote', detail: `connected to ${state.endpoint}` });

  await page.getByRole('button', { name: 'Home', exact: true }).click();
  await page.getByRole('button', { name: 'Select Workspace Workspace A', exact: true }).waitFor({ state: 'visible', timeout: 15_000 });

  await page.locator('#home-sidebar button[aria-label="New Conversation"]').click();
  await page.getByRole('button', { name: 'Choose Workspace', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Workspace A', exact: true }).click();
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Write the native report file and summarize it.');
  await page.screenshot({ path: join(evidenceDir, '01-action-draft.png') });
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  steps.push({ step: 'send-message', detail: 'submitted prompt from draft composer in Workspace A' });

  await page.getByText('Large write finished.', { exact: true }).waitFor({ state: 'visible', timeout: 30_000 });
  const sessionButton = page.locator('button[data-session-id][aria-current="page"]');
  const sessionId = await sessionButton.getAttribute('data-session-id');
  if (!sessionId) throw new Error('Expected active session ID in sidebar after first submit');
  steps.push({ step: 'settled-reply', detail: `sessionId=${sessionId}, final reply visible` });

  const turnProcess = page.locator('[data-turn-process][aria-expanded]').first();
  if ((await turnProcess.count()) > 0 && (await turnProcess.getAttribute('aria-expanded')) === 'false') {
    await turnProcess.click();
  }
  await page.screenshot({ path: join(evidenceDir, '02-final-chat-state.png') });
  const ariaSnapshot = await page.locator('#session-view').ariaSnapshot();
  writeFileSync(join(evidenceDir, '02-final-chat.aria.txt'), ariaSnapshot + '\n', 'utf8');

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('[data-harness-frame]', { timeout: 20_000 });
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  await settings.waitFor({ state: 'visible', timeout: 15_000 });
  await page.getByRole('tablist', { name: 'Settings pages', exact: true }).getByRole('tab', { name: 'Advanced', exact: true }).click();
  if (!(await connRegion.isVisible())) {
    await settings.getByRole('button', { name: 'Connection', exact: true }).click();
    await connRegion.waitFor({ state: 'visible', timeout: 10_000 });
  }
  const modeReload = page.getByLabel('Connection mode');
  if (!(await modeReload.textContent())?.includes('Remote')) {
    await modeReload.click();
    await page.getByRole('option', { name: /Remote/ }).click();
  }
  await page.getByLabel('WebSocket endpoint').fill(state.endpoint);
  await page.getByLabel('Access token').fill(token);
  await page.getByRole('button', { name: 'Connect', exact: true }).click();
  await page.locator('.connection-status', { hasText: 'Connected' }).waitFor({ state: 'visible', timeout: 15_000 });
  await page.getByRole('button', { name: 'Home', exact: true }).click();
  await page.locator(`button[data-session-id="${sessionId}"]`).click();
  await page.getByText('Large write finished.', { exact: true }).waitFor({ state: 'visible', timeout: 20_000 });
  await page.screenshot({ path: join(evidenceDir, '03-reloaded-history.png') });
  steps.push({ step: 'reload-history', detail: `reopened session ${sessionId} and confirmed persisted reply` });

  const providerRes = await fetch(`${state.providerControl}/requests`);
  const providerReport = await providerRes.json() as { requests?: unknown[] };
  writeFileSync(join(evidenceDir, 'provider-report.json'), JSON.stringify(providerReport, null, 2) + '\n', 'utf8');

  const writtenFile = join(state.workspaceA, 'large-write.md');
  const writtenExists = existsSync(writtenFile);
  const writtenText = writtenExists ? readFileSync(writtenFile, 'utf8') : '';
  const writtenLines = writtenText ? writtenText.trim().split('\n').length : 0;

  const catalogPath = join(state.runtimeRoot, 'sessions/catalog.json');
  const catalog = existsSync(catalogPath) ? JSON.parse(readFileSync(catalogPath, 'utf8')) : null;
  const sessionDir = join(state.runtimeRoot, 'sessions');
  const dbFiles = existsSync(sessionDir) ? readdirSync(sessionDir).filter(f => f.includes(sessionId)) : [];

  const sideEffects = {
    sessionId,
    writtenFile,
    writtenExists,
    writtenBytes: writtenExists ? statSync(writtenFile).size : 0,
    writtenLines,
    containsExpectedRow299: writtenText.includes('Row 299: preserve original content 水 and native tool identity.'),
    catalogHasSession: Boolean(catalog?.sessions?.[sessionId]),
    sessionStorageEntries: dbFiles,
    providerRequestCount: Array.isArray(providerReport.requests) ? providerReport.requests.length : 0,
    consoleErrors,
  };
  writeFileSync(join(evidenceDir, 'side-effects.json'), JSON.stringify(sideEffects, null, 2) + '\n', 'utf8');

  if (!sideEffects.writtenExists || !sideEffects.containsExpectedRow299) {
    throw new Error(`Expected native write tool output missing in ${writtenFile}`);
  }
  if (!sideEffects.catalogHasSession) {
    throw new Error(`Expected session ${sessionId} in ${catalogPath}`);
  }
  if (sideEffects.providerRequestCount !== 3) {
    throw new Error(`Expected 3 provider requests for web_large_write, got ${sideEffects.providerRequestCount}`);
  }
  if (consoleErrors.length > 0) {
    throw new Error(`Console/page errors observed:\n${consoleErrors.join('\n')}`);
  }

  await context.tracing.stop({ path: join(evidenceDir, 'trace.zip') });
  const summary = {
    ok: true,
    feature: 'chat-flow',
    entryPoint: 'Home -> New Conversation -> Workspace A -> Composer',
    runId: state.runId,
    scenario: state.scenario,
    evidenceDir,
    steps,
    sideEffects,
  };
  writeFileSync(join(evidenceDir, 'summary.json'), JSON.stringify(summary, null, 2) + '\n', 'utf8');
  console.log(JSON.stringify(summary, null, 2));
} catch (error) {
  try { await page.screenshot({ path: join(evidenceDir, 'failure.png') }); } catch {}
  try { await context.tracing.stop({ path: join(evidenceDir, 'trace.zip') }); } catch {}
  console.error(String(error));
  process.exitCode = 1;
} finally {
  await browser.close();
}
