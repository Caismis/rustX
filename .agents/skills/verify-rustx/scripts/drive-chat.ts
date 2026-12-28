#!/usr/bin/env -S node --experimental-transform-types
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { chooseWorkspace, connectRemote, openExistingSession } from '../../../../web-console/test/e2e/shell-actions.ts';
import { AppServerHost } from '../../../../tui/src/app-server/host.ts';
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

  await connectRemote(page, state.endpoint, token);
  steps.push({ step: 'connect-remote', detail: `connected to ${state.endpoint}` });
  await chooseWorkspace(page, 'Workspace A');
  const remote = await AppServerHost.connectRemote({ endpoint: state.endpoint, token });
  let sessionId: string;
  try {
    sessionId = (await remote.createSession({ cwd: state.workspaceA })).session.id;
    await remote.renameSession(sessionId, 'Native report');
  } finally {
    await remote.shutdown();
  }
  await openExistingSession(page, sessionId);
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  await composer.fill('Write the native report file and summarize it.');
  await page.screenshot({ path: join(evidenceDir, '01-action-draft.png') });
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  steps.push({ step: 'send-message', detail: 'submitted prompt in the named Workspace A session' });

  await page.getByText('Large write finished.', { exact: true }).waitFor({ state: 'visible', timeout: 30_000 });
  const sessionButton = page.locator('button[data-session-id][aria-current="page"]');
  if (await sessionButton.getAttribute('data-session-id') !== sessionId) throw new Error('Expected the named session to remain active');
  steps.push({ step: 'settled-reply', detail: `sessionId=${sessionId}, final reply visible` });

  async function inspectWrite() {
    const processButton = page.getByRole('button', { name: /^Took/ });
    if (await processButton.getAttribute('aria-expanded') === 'false') await processButton.click();
    const step = page.locator('[data-step-process] > button[aria-expanded]').first();
    if (await step.getAttribute('aria-expanded') === 'false') await step.click();
    const call = page.locator('[data-tool-call-id="large-write"]');
    await call.getByRole('button', { name: /^write/ }).click();
    await call.getByText('Native write report').waitFor({ state: 'visible' });
  }
  await inspectWrite();
  await page.screenshot({ path: join(evidenceDir, '02-final-chat-state.png') });
  const ariaSnapshot = await page.locator('#session-view').ariaSnapshot();
  writeFileSync(join(evidenceDir, '02-final-chat.aria.txt'), ariaSnapshot + '\n', 'utf8');

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('[data-harness-frame]', { timeout: 20_000 });
  await connectRemote(page, state.endpoint, token);
  await page.locator(`button[data-session-id="${sessionId}"]`).click();
  await page.getByText('Large write finished.', { exact: true }).waitFor({ state: 'visible', timeout: 20_000 });
  await inspectWrite();
  await page.screenshot({ path: join(evidenceDir, '03-reloaded-history.png') });
  steps.push({ step: 'reload-history', detail: `reopened session ${sessionId} and confirmed persisted reply` });

  const providerRes = await fetch(`${state.providerControl}/requests`);
  const providerReport = await providerRes.json() as { requests?: unknown[] };
  writeFileSync(join(evidenceDir, 'provider-report.json'), JSON.stringify(providerReport, null, 2) + '\n', 'utf8');

  const provider = await (await fetch(`${state.providerControl}/state`)).json() as { ok: boolean; stepsSettled: number };
  const writtenFile = join(state.workspaceA, 'large-write.md');
  const writtenExists = existsSync(writtenFile);
  const writtenText = writtenExists ? readFileSync(writtenFile, 'utf8') : '';
  const writtenLines = writtenText ? writtenText.trim().split('\n').length : 0;

  const expectedText = '# Native write report\n\n' + Array.from({ length: 300 },
    (_, i) => `Row ${i}: preserve original content 水 and native tool identity.`).join('\n');

  const catalogPath = join(state.runtimeRoot, 'sessions/catalog.json');
  const catalog = existsSync(catalogPath) ? JSON.parse(readFileSync(catalogPath, 'utf8')) : null;
  const database = join(state.runtimeRoot, 'sessions', sessionId, 'store.sqlite');
  const storage = statSync(database, { throwIfNoEntry: false });

  const sideEffects = {
    sessionId,
    writtenFile,
    writtenExists,
    writtenBytes: writtenExists ? statSync(writtenFile).size : 0,
    writtenLines,
    matchesExpectedReport: writtenText === expectedText,
    catalogHasSession: Boolean(catalog?.sessions?.[sessionId]),
    sessionDatabase: database,
    databaseBytes: storage?.isFile() ? storage.size : 0,
    settledRequests: provider.stepsSettled,
    providerOk: provider.ok,
    providerRequestCount: Array.isArray(providerReport.requests) ? providerReport.requests.length : 0,
    consoleErrors,
  };
  writeFileSync(join(evidenceDir, 'side-effects.json'), JSON.stringify(sideEffects, null, 2) + '\n', 'utf8');

  if (!sideEffects.writtenExists || !sideEffects.matchesExpectedReport) {
    throw new Error(`Missing or incorrect native write output in ${writtenFile}`);
  }
  if (!sideEffects.catalogHasSession) {
    throw new Error(`Expected session ${sessionId} in ${catalogPath}`);
  }
  if (!sideEffects.databaseBytes) throw new Error(`Missing or empty session database at ${database}`);
  if (!provider.ok || provider.stepsSettled !== 3) {
    throw new Error(`Expected web_large_write to settle successfully, got ${provider.stepsSettled} settled requests`);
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
