import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {setTimeout as measureInterval} from 'node:timers/promises';
import {AppServerHost} from '../../tui/src/app-server/host.ts';
import {connectRemote, sessionTree} from '../../web-console/test/e2e/shell-actions.ts';

const [manifest, proof, output, count = '50', repetitions = '2', retirement] = process.argv.slice(2);
const size = Number(count), passes = Number(repetitions);
assert.ok(Number.isSafeInteger(size) && size >= 1 && Number.isSafeInteger(passes) && passes >= 1);
assert.ok(retirement === undefined || (retirement === '--check-retirement' && size > 1));
const state = JSON.parse(readFileSync(manifest, 'utf8'));
const seed = JSON.parse(readFileSync(proof, 'utf8'));
assert.ok(seed.matchesExpectedReport && seed.providerOk && seed.catalogHasSession);
const token = readFileSync(state.tokenFile, 'utf8').trim();
const {chromium, expect} = createRequire(new URL('../../web-console/package.json', import.meta.url))('@playwright/test');
const browser = await chromium.launch({executablePath: process.env.RUSTX_CHROME_BIN ?? '/usr/bin/google-chrome', headless: true});
const stats: object[] = [];
const samples: object[] = [];
const failures: object[] = [];
const requests: Record<string, number> = {};
let sent = 0, received = 0, generation = 0, phase = 'connect', visit = 0;
const save = () => writeFileSync(output, JSON.stringify({browser: browser.version(), size, passes, stats, samples, failures, requests, sent, received}, null, 2) + '\n');

try {
  const host = await AppServerHost.connectRemote({endpoint: state.endpoint, token});
  try {
    const {window} = await host.client.call('session/history', {
      session_id: seed.sessionId, at: {type: 'latest'}, limit: 32,
    }, 'session_history');
    const closing = window.page.entries?.find(row => row.completed_response)?.completed_response;
    assert.ok(closing);
    const sessions: string[] = [seed.sessionId];
    while (sessions.length < size) {
      const fork = await host.client.call('thread/fork', {
        numbered_title: false, correlation: crypto.randomUUID(),
        session_id: seed.sessionId, boundary: closing.closing_locator, side: 'after',
        surface_revision: closing.surface_revision,
      }, 'session_transition');
      await host.renameSession(fork.session.id, 'History ' + sessions.length);
      sessions.push(fork.session.id);
    }
    const context = await browser.newContext({viewport: {width: 1440, height: 1000}, locale: 'en-US'});
    await context.addInitScript(() => localStorage.setItem('rustx-locale-v1', 'en'));
    const page = await context.newPage();
    const cdp = await context.newCDPSession(page);
    page.on('websocket', socket => {
      if (socket.url() !== new URL(state.endpoint).href) return;
      const connection = ++generation;
      const pending = new Map<number, {method: string; phase: string; visit: number}>();
      socket.on('framesent', ({payload}) => {
        sent += Buffer.byteLength(payload);
        const rpc = JSON.parse(payload.toString());
        if (!rpc.method) return;
        requests[rpc.method] = (requests[rpc.method] ?? 0) + 1;
        pending.set(rpc.id, {method: rpc.method, phase, visit});
      });
      socket.on('framereceived', ({payload}) => {
        received += Buffer.byteLength(payload);
        const rpc = JSON.parse(payload.toString());
        if (rpc.method) return;
        if (rpc.error) failures.push({...pending.get(rpc.id), connection, reason: rpc.error.data?.kind ?? 'rpc_error'});
        pending.delete(rpc.id);
      });
    });
    page.on('pageerror', () => failures.push({phase, reason: 'pageerror'}));
    async function snapshot(visited: number, timing?: {elapsedMs: number; graceMs?: number}) {
      const before = {...requests};
      await measureInterval(1000);
      const quiet = Object.fromEntries(Object.entries(requests).flatMap(([method, total]) => {
        const calls = total - (before[method] ?? 0);
        return calls ? [[method, calls]] : [];
      }));
      await cdp.send('HeapProfiler.collectGarbage');
      const heap = await cdp.send('Runtime.getHeapUsage');
      const views: string[] = await page.evaluate(() => JSON.parse(localStorage.getItem('rustx-console-view-v3') ?? '{}').openViews ?? []);
      const {snapshot} = await host.client.call('server/diagnostics', {}, 'diagnostics');
      stats.push({phase, visited, ...timing, saved: views.length, sent, received, generation, quiet, requests: {...requests},
        heapBytes: heap.usedSize, attachments: snapshot.external_attachments, loaded: snapshot.loaded,
        active: snapshot.active_roots, deliveryFailures: snapshot.transport.delivery_failures});
      save();
      if (retirement && visited > 0) {
        const observing = phase === 'draft' || phase === 'retired' || phase === 'reopen';
        assert.equal(snapshot.external_attachments, observing ? 1 : 0);
        assert.equal(requests['thread/resume'] ?? 0, phase === 'reopen' ? 3 : observing ? 2 : 0);
        assert.equal(requests['turn/start'] ?? 0, 0);
        assert.ok(requests['session/history'] > 0);
        if (phase === 'idle') assert.deepEqual(quiet, {});
        assert.equal(snapshot.active_roots, 0);
        assert.equal(Number(snapshot.transport.delivery_failures), 0);
        const expected = phase === 'first' ? sessions.slice(-visited)
          : phase === 'restore' || phase === 'idle' ? sessions.slice(0, visited) : sessions;
        assert.deepEqual(views.sort(), [...expected].sort());
      }
      return snapshot;
    }
    const connect = async () => {
      await page.goto(state.webUrl, {waitUntil: 'domcontentloaded'});
      await page.waitForSelector('[data-harness-frame]');
      await connectRemote(page, state.endpoint, token);
      await page.locator('button[data-session-id]').first().waitFor();
    };
    const select = async (id: string) => {
      const row = page.locator(`button[data-session-id="${id}"]`);
      const more = page.getByRole('button', {name: /^Show [0-9]+ more sessions$/});
      const next = page.getByRole('button', {name: 'Next', exact: true});
      const prev = page.getByRole('button', {name: 'Previous', exact: true});
      let forward = true;
      for (let step = 0; step <= 2 * size && !await row.isVisible(); step++) {
        if (await more.isVisible()) {
          await more.click();
          continue;
        }
        if (!await next.isEnabled()) forward = false;
        const first = await page.locator('button[data-session-id]').first().getAttribute('data-session-id');
        await (forward ? next : prev).click();
        await expect(page.locator('button[data-session-id]').first()).not.toHaveAttribute('data-session-id', first);
      }
      await row.click();
      const name = id === seed.sessionId ? 'Native report' : 'History ' + sessions.indexOf(id);
      await expect(page.getByLabel('Session title', {exact: true})).toHaveText(name);
      await expect(page.getByRole('textbox', {name: 'Message', exact: true})).toBeEditable();
      await page.getByText('Large write finished.', {exact: true}).waitFor({state: 'visible'});
    };
    await connect();
    await snapshot(0);
    for (let pass = 0; pass < passes; pass++) {
      phase = pass ? 'revisit' : 'first';
      const order = [...sessions].reverse();
      for (const [i, id] of order.entries()) {
        visit = i + 1;
        const began = performance.now();
        await select(id);
        samples.push({pass, index: i, ms: performance.now() - began});
        if ([1, 5, 20, size].includes(i + 1)) await snapshot(i + 1);
      }
      phase = 'reconnect';
      const began = performance.now();
      await connect();
      await select(order.at(-1)!);
      samples.push({pass, reconnectMs: performance.now() - began});
      await snapshot(size);
    }
    for (const tabs of new Set([1, 5, 20, size].filter(n => n <= size))) {
      phase = 'restore';
      visit = tabs;
      const views = sessions.slice(0, tabs);
      await page.evaluate(({endpoint, openViews}) => {
        localStorage.setItem('rustx-console-view-v3', JSON.stringify({
          endpoint, openViews, route: {kind: 'session', sessionId: openViews[0]},
        }));
      }, {endpoint: state.endpoint, openViews: views});
      await connect();
      await expect(page.getByLabel('Session title', {exact: true})).toHaveText('Native report');
      await page.getByText('Large write finished.', {exact: true}).waitFor({state: 'visible'});
      await snapshot(tabs);
      phase = 'idle';
      await snapshot(tabs);
      const saved = await page.evaluate(() => JSON.parse(localStorage.getItem('rustx-console-view-v3')!).openViews);
      if (saved.length !== tabs || !views.every(id => saved.includes(id))) {
        failures.push({phase, visit, reason: 'lost_tabs', saved: saved.length});
      }
    }
    if (retirement) {
      const id = sessions.at(-1)!;
      const composer = page.getByRole('textbox', {name: 'Message', exact: true});
      const draft = 'Review after the runtime retires';
      const inspect = async () => (await host.client.call('server/diagnostics', {}, 'diagnostics')).snapshot;
      const attached = async (target: string) => {
        await expect.poll(async () => {
          const current = await inspect();
          return current.external_attachments === 1 && current.sessions.some(
            entry => entry.session_id === target && entry.external_attachments === 1,
          );
        }).toBe(true);
      };
      const activate = async (target: string) => {
        await select(target);
        const resumes = requests['thread/resume'] ?? 0;
        await sessionTree(page);
        const tree = page.getByRole('dialog', {name: 'Session tree', exact: true});
        await tree.getByRole('option').first().waitFor();
        await page.keyboard.press('Escape');
        await expect(tree).toBeHidden();
        assert.equal(requests['thread/resume'], resumes + 1);
        await attached(target);
      };
      phase = 'draft';
      await activate(id);
      await composer.fill(draft);
      await activate(seed.sessionId);
      await expect(composer).toHaveValue('');
      const before = await snapshot(size);
      const prior = before.sessions.find(entry => entry.session_id === id);
      assert.ok(prior?.incarnation);
      assert.equal(prior.external_attachments, 0);
      const connection = generation;
      const atRest = {...requests};
      const graceMs = Number(before.policy.idle_grace_seconds) * 1000;
      assert.ok(Number.isFinite(graceMs) && graceMs > 0);

      phase = 'retired';
      const start = performance.now();
      await measureInterval(graceMs);
      await expect.poll(async () => {
        const state = await inspect();
        return state.loaded === 1 && !state.loading && !state.unloading;
      }, {timeout: 30_000, intervals: [500, 1000]}).toBe(true);
      await attached(seed.sessionId);
      const retired = await snapshot(size, {graceMs, elapsedMs: performance.now() - start});
      assert.equal(retired.loaded, 1);
      assert.equal(generation, connection);
      for (const [method, total] of Object.entries(requests)) {
        if (method !== 'thread/list' && method !== 'thread/status/read') {
          assert.equal(total, atRest[method] ?? 0, method);
        }
      }
      assert.equal(Number(retired.unload_failures), 0);

      phase = 'reopen';
      const began = performance.now();
      await activate(id);
      await expect(composer).toHaveValue(draft);
      const resumed = await snapshot(size, {elapsedMs: performance.now() - began});
      const current = resumed.sessions.find(entry => entry.session_id === id);
      assert.ok(current?.incarnation);
      assert.notEqual(current.incarnation, prior.incarnation);
      assert.equal(generation, connection);
    }
    assert.ok(sent && received && generation >= passes + 1);
    assert.deepEqual(failures, []);
  } finally {
    await host.shutdown();
  }
} finally {
  save();
  await browser.close();
}
