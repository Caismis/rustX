import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {createRequire} from 'node:module';
import {connectRemote} from '../../web-console/test/e2e/shell-actions.ts';
import {routeWorkspaceHost} from '../../web-console/test/e2e/workspace-host.ts';
import {appendFileSync, cpSync, existsSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {AppServerHost} from '../../tui/src/app-server/host.ts';
import {startDogfood} from '../../web-console/test/e2e/dogfood-server.ts';

const [seed, count, output, left, right] = process.argv.slice(2);
assert.ok(['1000', '10000', '100000'].includes(count) && existsSync(seed));
assert.ok(!existsSync(output));
const scratch = mkdtempSync(join(tmpdir(), 'history-reads-'));
const executable = join(scratch, 'app');
const profile = join(scratch, 'profile');
process.env.RUSTX_BINARY = join(executable, 'rustx');
process.env.RUSTX_RETENTION_PROFILE = profile;
function selectBuild(path: string) {
  rmSync(executable, {force: true});
  symlinkSync(resolve(path), executable, 'dir');
}
selectBuild(left);
const fixture = await startDogfood('session_history_cost');
const runtime = join(fixture.directory, 'runtime');
const observe = () => AppServerHost.connectRemote({endpoint: fixture.endpoint, token: fixture.token});
const earlier = 'Check the old ledger';
const observation = 'SAVED-OBSERVATION-水';
const original = 'Keep this first version';
const finalAnswer = 'First version ready.';
const edit = 'Send the revised version';
const file = join(fixture.workspaceA, 'observation.txt');
const deadline = 600_000;
const note = (...message: unknown[]) => console.log(new Date().toISOString(), ...message);
type Host = Awaited<ReturnType<typeof observe>>;
type Scope = {session_id: string; node_id: string};

async function seedHistory() {
  const host = await observe();
  const {session, thread} = await host.client.call('thread/start', {
    settings: {cwd: fixture.workspaceA},
  }, 'session_transition');
  await host.renameSession(session.id, 'Original history');
  await host.shutdown();
  note('created session');
  const database = join(runtime, 'sessions', session.id, 'store.sqlite');
  await fixture.restartApp(() => {
    writeFileSync(fixture.settings, readFileSync(fixture.settings, 'utf8')
      .replaceAll('context_window = 128000', 'context_window = 16000000'));
    assert.ok(existsSync(database), database);
    const result = execFileSync(seed, ['--ignored', '--test-threads=1', 'seed_session_reads'], {
      encoding: 'utf8', timeout: deadline,
      env: {...process.env, RUSTX_MEASURE_SESSION: database, RUSTX_MEASURE_MESSAGES: count, RUSTX_MEASURE_CONVERSATION: thread.id},
    });
    assert.match(result, /test result: ok. 1 passed/);
  });
  note('seeded', count);
  await fixture.bindExecution(session.id, fixture.workspaceA);
  writeFileSync(file, observation + '\n' + '漢字 observation.\n'.repeat(400));
  const live = await observe();
  try {
    const view = await live.attach(session.id, thread.nodeId, undefined, thread.id);
    let turns = 0;
    const send = async (text: string) => {
      const last = view.state.attempt?.attemptId;
      await live.client.call('inbound/queue', {target: view.target, inputId: 'input-' + ++turns,
        content: [{type: 'text', text}]}, 'inbound_accepted');
      const end = performance.now() + deadline;
      for (;;) {
        const attempt = view.state.attempt;
        if (attempt && attempt.attemptId !== last && attempt.phase.type === 'settled') {
          note('turn', turns, attempt.phase.outcome.type);
          assert.equal(attempt.phase.outcome.type, 'completed');
          break;
        }
        assert.ok(performance.now() < end, 'turn settlement timed out');
        await delay(50);
      }
    };
    await send(earlier);
    await send('Preserve the earlier work');
    const receipt = await view.compactContext();
    assert.ok(receipt);
    note('compacted');
    await send('Read the saved observation');
    await send(original);
    const status = await fixture.control('state');
    assert.ok(status.stepsSettled >= 6);
    record({summaries: status.stepsSettled - 5});
    note('summaries', status.stepsSettled - 5);
  } finally {
    await live.shutdown();
  }
  writeFileSync(file, 'replaced after the read');
  return {session_id: session.id, node_id: thread.nodeId};
}

async function latest(host: Host, scope: Scope) {
  return (await host.client.call('session/history', {...scope, at: {type: 'latest'}, limit: 32}, 'session_history')).window.page;
}

async function branch(host: Host, scope: Scope) {
  const rows = await latest(host, scope);
  const closing = rows.entries.findLast(entry => entry.completed_response)?.completed_response;
  assert.ok(closing);
  const {session, thread} = await host.client.call('session/branch', {
    ...scope, boundary: closing.closing_locator, surface_revision: closing.surface_revision, side: 'after',
  }, 'session_transition');
  assert.equal(session.id, scope.session_id);
  assert.notEqual(thread.nodeId, scope.node_id);
  return {session_id: session.id, node_id: thread.nodeId};
}

async function branches(root: Scope) {
  const host = await observe();
  try {
    let leaf = root;
    await host.attach(root.session_id, root.node_id);
    for (let depth = 1; depth <= 5; depth++) {
      leaf = await branch(host, leaf);
      if (depth === 5) await host.openNode(leaf.session_id, leaf.node_id);
      note('fork depth', depth);
    }
    return leaf;
  } finally {
    await host.shutdown();
  }
}

type Counters = Record<string, number>;
async function counters(host: Host): Promise<Counters> {
  writeFileSync(profile + '.request', '');
  await host.client.call('server/diagnostics', {}, 'diagnostics');
  assert.ok(!existsSync(profile + '.request'));
  const sqlite = JSON.parse(readFileSync(profile + '.counters', 'utf8')).sqlite;
  assert.ok(Number.isSafeInteger(sqlite.reconstructions));
  return sqlite;
}

type Evidence = {bytes: number; parts?: number; digest: string};
function evidence(value: unknown): Evidence {
  const bytes = Buffer.from(JSON.stringify(value));
  return {bytes: bytes.length, digest: createHash('sha256').update(bytes).digest('hex')};
}
function check(side: number, phase: string, digest: string) {
  if (side) assert.equal(digest, checks.get(phase), phase);
  else checks.set(phase, digest);
}
function work(before: Counters, after: Counters) {
  return Object.fromEntries(['frozen_inputs', 'reconstructions', 'reconstructed_originals',
    'parent_reads', 'lineage_messages', 'statements', 'open_attempts'].map(key => [key, after[key] - before[key]]));
}
const checks = new Map<string, string>();
const millis = (ms: number) => Math.round(ms * 1000) / 1000;
function record(data: object) {
  appendFileSync(output, JSON.stringify(data) + '\n');
}

function observer(host: Host, side: number) {
  const requests: {method: string; ms: number; error?: string}[] = [];
  const pending = new Set<object>();
  const time = async <T,>(phase: string, operation: () => Promise<T>, describe?: (result: T) => Evidence) => {
    const before = await counters(host);
    const from = requests.length;
    const start = performance.now();
    const result = await operation();
    const ms = millis(performance.now() - start);
    if (phase.startsWith('web/')) {
      const until = performance.now() + deadline;
      do {
        await delay(80);
        assert.ok(performance.now() < until, phase + ' did not settle');
      } while (pending.size);
    }
    const settledMs = millis(performance.now() - start);
    const after = await counters(host);
    const countersDelta = work(before, after);
    const evidence = describe?.(result);
    if (evidence?.digest) check(side, phase, evidence.digest);
    note(side, phase, ms, countersDelta.frozen_inputs, countersDelta.reconstructions, countersDelta.parent_reads);
    record({side, phase, ms, settledMs, ...countersDelta, ...evidence, rpc: requests.slice(from)});
    return result;
  };
  return {time, requests, inFlight: pending};
}
async function audit(host: Host, scope: Scope, side: number, binary: string) {
  const {time} = observer(host, side);
  const summary = await time('rpc/timeline', async () => (await host.client.call('session/traceHistory',
    {...scope, limit: 32}, 'session_trace_history')).page, result => evidence(result.records));
  const requests = summary.records.filter(r => r.kind === 'request');
  assert.equal(requests.length, 5);
  for (const row of requests) assert.ok(row.request?.usage);
  assert.ok(summary.records.some(r => r.kind === 'compaction'));
  for (const [label, row] of [['before', requests[0]], ['after', requests.at(-1)!]] as const) {
    const name = 'rpc/' + label + '-';
    const page = await time(name + 'summary', async () => (await host.client.call('session/traceHistoryDetail',
      {...scope, record_id: row.id}, 'session_trace_history_detail')).page, result => evidence(result.items));
    assert.equal(page.items[0].identity, row.id);
    const cut = page.read_cut;
    const domain = page.domain + '.request.messages';
    const messages = (offset: number) => host.client.call('session/tracePage',
        {...scope, cut, domain, offset, limit: 16}, 'checkpoint_page').then(r => r.page);
    const first = await time(name + 'first', () => messages(0), result => evidence(result.items));
    const n = Number(first.total);
    const tail = await time(name + 'last', () => messages(n - 2), result => evidence(result.items));
    assert.ok(tail.next_offset == null);
    const read = async (selection: string, index: number) => {
      const buffers = [];
      let offset = 0;
      for (;;) {
        const {chunk} = await host.client.call('session/traceValueRead',
          {...scope, cut, domain: selection, item_offset: index, path: [], offset, max_bytes: 65536}, 'checkpoint_value_chunk');
        assert.equal(chunk.offset, offset);
        const bytes = Buffer.from(chunk.bytes_base64, 'base64');
        assert.ok(bytes.length);
        buffers.push(bytes);
        offset += bytes.length;
        if (chunk.next_offset == null) {
          assert.equal(offset, chunk.readable_end);
          break;
        }
        assert.equal(chunk.next_offset, offset);
      }
      return {bytes: Buffer.concat(buffers), parts: buffers.length};
    };
    const ordinal = label === 'before' ? n - 2 : n - 1;
    const value = await time(name + 'message', () => read(domain, ordinal),
      result => ({...evidence(JSON.parse(result.bytes.toString())), parts: result.parts}));
    assert.ok(value.bytes.includes(label === 'before' ? earlier : original));
    if (label === 'before') {
      assert.ok(n >= Number(count));
      const native = execFileSync(join(binary, 'tests'), ['--ignored', '--nocapture', '--test-threads=1', 'audit_session_reads'], {
        encoding: 'utf8', timeout: deadline,
        env: {...process.env, RUSTX_MEASURE_SESSION: join(scratch, 'root', 'sessions', scope.session_id, 'store.sqlite'),
          RUSTX_MEASURE_IDENTITY: JSON.stringify({attempt_id: row.location.attempt_id, turn: row.location.step_id,
            retry_number: row.request!.retry_number}),
          RUSTX_MEASURE_SEQUENCE: row.id.slice(6), RUSTX_MEASURE_CONVERSATION: cut.source_cut.read.conversation_id},
      });
      assert.match(native, /test result: ok. 1 passed/);
      const rows = [...native.matchAll(/NATIVE (\{.*\})/g)];
      assert.equal(rows.length, 2);
      for (const match of rows) {
        const {phase, before, after, ms, ...rest} = JSON.parse(match[1]);
        check(side, phase, rest.digest);
        note(side, phase, millis(ms), rest.bytes);
        record({side, phase, ms: millis(ms), ...rest, ...work(before, after)});
      }
    } else {
      assert.ok(n < Number(count));
      const full = await time(name + 'full', () => read(page.domain, 0),
        result => ({digest: createHash('sha256').update(result.bytes).digest('hex'),
          bytes: result.bytes.length, parts: result.parts}));
      const detail = JSON.parse(full.bytes.toString());
      assert.equal(detail.id, row.id);
      assert.equal(detail.request.messages.length, n);
      assert.deepEqual(detail.request.messages.at(-1), JSON.parse(value.bytes.toString()));
      assert.ok(full.bytes.includes(observation) && !full.bytes.includes('replaced after the read'));
      assert.ok(full.bytes.includes(original) && !full.bytes.includes(finalAnswer));
    }
    record({side, phase: name + 'messages', count: n});
  }
}

const webRequire = createRequire(new URL('../../web-console/package.json', import.meta.url));
const {chromium, expect} = webRequire('@playwright/test') as typeof import('@playwright/test');

async function webOpen(browser: import('@playwright/test').Browser, url: string, scope: Scope,
    side: number, host: Host, phase: string, action?: 'trace' | 'edit' | 'fork') {
  const {time, requests, inFlight} = observer(host, side);
  const source = phase.includes('leaf') ? 'leaf' : 'root';
  const context = await browser.newContext({viewport: {width: 1440, height: 1000}, locale: 'en-US'});
  await context.addInitScript(() => localStorage.setItem('rustx-locale-v1', 'en'));
  const page = await context.newPage();
  page.setDefaultTimeout(deadline);
  const errors: string[] = [];
  let child: string | undefined;
  let branch: string | undefined;
  page.on('pageerror', error => errors.push(error.message));
  page.on('websocket', socket => {
    if (socket.url() !== new URL(fixture.endpoint).href) return;
    const pending = new Map<number, {method: string; start: number}>();
    socket.on('framesent', ({payload}) => {
      const rpc = JSON.parse(payload.toString());
      if (rpc.method && rpc.id != null) {
        const sent = {method: rpc.method, start: performance.now()};
        pending.set(rpc.id, sent);
        if (rpc.method !== 'session/traceLive') inFlight.add(sent);
      }
    });
    socket.on('framereceived', ({payload}) => {
      const {id, result, error} = JSON.parse(payload.toString());
      const req = pending.get(id);
      if (!req) return;
      pending.delete(id);
      inFlight.delete(req);
      requests.push({method: req.method, ms: millis(performance.now() - req.start), error: error?.data?.kind});
      if (error && !(req.method === 'session/history' && error.data?.kind === 'stale_runtime')) {
        errors.push(req.method + ' ' + JSON.stringify(error).slice(0, 200));
      }
      if (req.method === 'thread/fork') child = result?.session.id;
      if (req.method === 'session/branch') branch = result?.thread.nodeId;
    });
  });
  const button = (name: string) => page.getByRole('button', {name, exact: true});
  const tab = (name: string) => page.getByRole('tab', {name, exact: true});
  const visible = (value: string) => page.getByText(value, {exact: true}).waitFor({state: 'visible'});
  const message = page.getByRole('textbox', {name: 'Message', exact: true});
  const article = page.getByRole('article', {name: 'Your message'}).filter({hasText: original});
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto(url, {waitUntil: 'domcontentloaded'});
    await page.waitForSelector('[data-harness-frame]');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const row = page.locator('button[data-session-id="' + scope.session_id + '"]');
    await row.waitFor();
    await time(phase, async () => {
      await row.click();
      await visible(finalAnswer);
      await expect(message).toBeEditable({timeout: deadline});
      await expect(article.getByRole('button', {name: 'Edit message'})).toBeEnabled({timeout: deadline});
    });
    if (action === 'trace') {
      const ledger = page.getByRole('table', {name: 'Trace ledger', exact: true});
      const inspector = page.getByRole('complementary', {name: 'Event details', exact: true});
      const row = ledger.locator('[data-request-owner]').last();
      await time('web/timeline', async () => {
        await tab('Trajectory').click();
        await row.waitFor();
      });
      await time('web/summary', async () => {
        await row.click();
        await inspector.getByRole('tab', {name: 'Request input', exact: true}).waitFor();
      });
      await time('web/input', async () => {
        await inspector.getByRole('tab', {name: 'Request input', exact: true}).click();
        await inspector.locator('[data-input-ordinal="0"]').waitFor();
      });
      const read = ledger.locator('[data-kind="tool"]').filter({hasText: 'observation.txt'}).first();
      await time('web/tool', async () => {
        await read.click();
        await inspector.getByRole('tab', {name: 'Result', exact: true}).click();
        await expect(inspector.getByRole('tabpanel')).toContainText(observation, {timeout: deadline});
      });
    }
    if (action === 'fork') {
      await time('web/fork', async () => {
        await button('Branch into a new Session').last().click();
        await page.locator('button[data-session-id][aria-current="page"]:not([data-session-id="' + scope.session_id + '"])').waitFor();
        assert.ok(child && child !== scope.session_id);
        await visible(finalAnswer);
        await visible('Saved observation verified.');
        await expect(message).toBeEditable({timeout: deadline});
      });
    }
    if (action === 'edit') {
      await article.getByRole('button', {name: 'Edit message'}).click();
      await article.getByRole('textbox').fill(edit);
      for (const [label, control, reply] of [
        ['edit', button('Retry'), 'Revised version ready.'],
        ['retry', button('Regenerate').last(), 'Regenerated version ready.'],
      ] as const) {
        const gate = source + '-' + label + '-' + side;
        const parent = branch ?? scope.node_id;
        await expect(control).toBeEnabled({timeout: deadline});
        await time('web/' + source + '-' + label, async () => {
          await control.click();
          await fixture.gate(gate, deadline);
        });
        await time('web/' + source + '-' + label + '-reply', async () => {
          await fixture.release(gate);
          await visible(reply);
          await expect(button('Regenerate').last()).toBeEnabled({timeout: deadline});
        });
        assert.ok(branch && branch !== parent);
        await visible(edit);
        await expect(page.getByText(finalAnswer, {exact: true})).toHaveCount(0);
      }
    }
    for (const [i, item] of requests.entries()) {
      if (item.error) assert.ok(requests.slice(i + 1).some(r => r.method === item.method && !r.error), item.method);
    }
    assert.deepEqual(errors, []);
  } catch (error) {
    console.error(errors, requests.slice(-9), (await page.locator('body').innerText()).slice(-680));
    throw error;
  } finally {
    await context.close();
  }
}

async function exercise(root: Scope) {
  const {preview} = await import(webRequire.resolve('vite'));
  const web = await preview({root: resolve('web-console'), configFile: false,
    preview: {host: '127.0.0.1', port: 0, strictPort: false}});
  const url = web.resolvedUrls.local[0];
  const browser = await chromium.launch({executablePath: process.env.RUSTX_CHROME_BIN ?? '/usr/bin/google-chrome', headless: true});
  const save = (name: string) => fixture.restartApp(() => cpSync(runtime, join(scratch, name), {recursive: true}));
  const reset = async (name: string, binary: string) => {
    await fixture.restartApp(() => {
      selectBuild(binary);
      rmSync(runtime, {recursive: true});
      cpSync(join(scratch, name), runtime, {recursive: true});
    });
    return observe();
  };
  try {
    await save('root');
    const leaf = await branches(root);
    await save('leaf');
    record({count: Number(count), browser: browser.version()});
    for (const [side, binary] of [left, right].entries()) {
      let host = await reset('root', binary);
      await audit(host, root, side, binary);
      await host.shutdown();
      host = await reset('root', binary);
      await webOpen(browser, url, root, side, host, 'web/root-cold', 'trace');
      await webOpen(browser, url, root, side, host, 'web/root-warm', 'fork');
      await host.shutdown();
      host = await reset('root', binary);
      await webOpen(browser, url, root, side, host, 'web/root-for-edit', 'edit');
      await host.shutdown();
      host = await reset('leaf', binary);
      await webOpen(browser, url, leaf, side, host, 'web/leaf-cold');
      await webOpen(browser, url, leaf, side, host, 'web/leaf-warm', 'edit');
      await host.shutdown();
    }
  } finally {
    await browser.close();
    await web.close();
  }
}

let success = false;
try {
  const root = await seedHistory();
  await exercise(root);
  success = true;
} catch (error) {
  console.error(error, fixture.diagnostics().appErrors.slice(-1250), fixture.diagnostics().providerErrors.slice(-220));
  console.error(JSON.stringify(await fixture.control('state')).slice(-450));
  throw error;
} finally {
  await fixture.stop(success);
  rmSync(scratch, {recursive: true, force: true});
}
