import assert from 'node:assert/strict';
import {execFileSync, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {createRequire} from 'node:module';
import {connectRemote} from '../../web-console/test/e2e/shell-actions.ts';
import {routeWorkspaceHost} from '../../web-console/test/e2e/workspace-host.ts';
import {appendFileSync, cpSync, existsSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join, resolve} from 'node:path';
import {DatabaseSync} from 'node:sqlite';
import {setTimeout as delay} from 'node:timers/promises';
import {AppServerRequestError} from '../../tui/src/app-server/client.ts';
import {AppServerHost} from '../../tui/src/app-server/host.ts';
import {startDogfood} from '../../web-console/test/e2e/dogfood-server.ts';

const [seed, count, output, left, right, seedBuild = left] = process.argv.slice(2);
assert.ok(['1000', '10000', '100000'].includes(count) && existsSync(seed));
assert.ok(!existsSync(output));
const browseSide = process.env.RUSTX_MEASURE_BROWSE;
assert.ok(browseSide === undefined || browseSide === '0' || browseSide === '1');
const scratch = mkdtempSync(join(tmpdir(), 'history-reads-'));
const executable = join(scratch, 'app');
const profile = join(scratch, 'profile');
process.env.RUSTX_BINARY = join(executable, 'rustx');
process.env.RUSTX_RETENTION_PROFILE = profile;
function selectBuild(path: string) {
  rmSync(executable, {force: true});
  symlinkSync(resolve(path), executable, 'dir');
}
selectBuild(seedBuild);
const fixture = await startDogfood('session_history_cost');
const runtime = join(fixture.directory, 'runtime');
const sessions = join(runtime, 'sessions');
const observe = () => AppServerHost.connectRemote({endpoint: fixture.endpoint, token: fixture.token});
const earlier = 'Check the old ledger';
const uncompressed = 'Preserve the earlier work';
const observation = 'SAVED-OBSERVATION-水';
const original = 'Keep this first version';
const finalAnswer = 'First version ready.';
const edit = 'Send the revised version';
const interrupted = 'Recover the interrupted read';
const submission = 'Continue from the saved conversation';
const submittedAnswer = 'Conversation continued.';
const file = join(fixture.workspaceA, 'observation.txt');
const deadline = 600_000;
const archive = process.env.RUSTX_MEASURE_ARCHIVE_RPC === '1';
const note = (...message: unknown[]) => console.log(new Date().toISOString(), ...message);
type Host = Awaited<ReturnType<typeof observe>>;
type Scope = {session_id: string; node_id: string};
const conversations = new Map<string, string>();
function scopeOf(thread: {sessionId: string; nodeId: string; id: string}): Scope {
  conversations.set(thread.nodeId, thread.id);
  return {session_id: thread.sessionId, node_id: thread.nodeId};
}

function save(name: string, signal: 'SIGKILL' | 'SIGTERM' = 'SIGTERM') {
  return fixture.restartApp(() => cpSync(sessions, join(scratch, name, 'sessions'), {recursive: true}), signal);
}

async function seedHistory() {
  const host = await observe();
  const {session, thread} = await host.client.call('thread/start', {
    settings: {cwd: fixture.workspaceA},
  }, 'session_transition');
  await host.renameSession(session.id, 'Original history');
  await host.shutdown();
  note('created session');
  const database = join(sessions, session.id, 'store.sqlite');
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
  let live = await observe();
  try {
    let view = await live.attach(session.id, thread.nodeId, undefined, thread.id);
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
    await send(uncompressed);
    await live.shutdown();
    await save('uncompressed');
    live = await observe();
    view = await live.attach(session.id, thread.nodeId, undefined, thread.id);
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
  assert.equal(session.id, thread.sessionId);
  return scopeOf(thread);
}

async function latest(host: Host, scope: Scope) {
  return (await host.client.call('session/history', {...scope, at: {type: 'latest'}, limit: 32}, 'session_history')).window.page;
}

function savedRequests(root: Scope) {
  const db = new DatabaseSync(join(scratch, 'root', 'sessions', root.session_id, 'store.sqlite'), {readOnly: true});
  try {
    const requests = db.prepare(`SELECT json_type(content,'$.input') AS kind,
      octet_length(content->'$.input') AS input_bytes, octet_length(content) AS request_bytes
      FROM documents WHERE kind='request' ORDER BY rowid`).all();
    assert.equal(requests.length, 5);
    record({requests});
  } finally {
    db.close();
  }
}

async function lastResponse(host: Host, scope: Scope) {
  const rows = await latest(host, scope);
  const closing = rows.entries.findLast(entry => entry.completed_response)?.completed_response;
  assert.ok(closing?.closing_message_id);
  return closing;
}

async function branch(host: Host, scope: Scope) {
  const closing = await lastResponse(host, scope);
  const {session, thread} = await host.client.call('session/branch', {
    ...scope, boundary: closing.closing_locator, surface_revision: closing.surface_revision, side: 'after',
  }, 'session_transition');
  assert.equal(session.id, scope.session_id);
  assert.notEqual(thread.nodeId, scope.node_id);
  assert.equal(session.id, thread.sessionId);
  return scopeOf(thread);
}

async function branches(root: Scope) {
  const host = await observe();
  try {
    let leaf = root;
    await host.attach(root.session_id, root.node_id);
    const originalId = (await lastResponse(host, root)).closing_message_id;
    for (let depth = 1; depth <= 5; depth++) {
      leaf = await branch(host, leaf);
      if (depth === 5) await host.openNode(leaf.session_id, leaf.node_id);
      note('fork depth', depth);
    }
    assert.equal((await lastResponse(host, leaf)).closing_message_id, originalId);
    return {leaf, originalId};
  } finally {
    await host.shutdown();
  }
}

async function crash(host: Host, root: Scope) {
  const view = await host.attach(root.session_id, root.node_id);
  await host.client.call('inbound/queue', {target: view.target, inputId: 'to-interrupt',
    content: [{type: 'text', text: interrupted}]}, 'inbound_accepted');
  await fixture.gate('crash', deadline);
  await save('crash', 'SIGKILL');
  await fixture.release('crash');
  await host.shutdown();
  note('killed after the next request reached the provider');
}

async function verifyRecovery(host: Host, root: Scope) {
  const {page} = await host.client.call('session/traceHistory', {...root, limit: 32}, 'session_trace_history');
  const requests = page.records.filter(r => r.kind === 'request');
  assert.equal(requests.length, 6);
  const row = requests.at(-1)!;
  assert.equal(row.state, 'incomplete');
  const detail = (await host.client.call('session/traceHistoryDetail',
    {...root, record_id: row.id}, 'session_trace_history_detail')).page;
  const domain = detail.domain + '.request.messages';
  const total = Number(detail.collections.find(c => c.domain === domain)!.total);
  const {chunk} = await host.client.call('session/traceValueRead',
    {...root, cut: detail.read_cut, domain, item_offset: total - 1, path: [], offset: 0, max_bytes: 65536},
    'checkpoint_value_chunk');
  const last = Buffer.from(chunk.bytes_base64, 'base64');
  assert.ok(chunk.next_offset == null);
  assert.equal(last.length, chunk.readable_end);
  assert.ok(last.includes(interrupted));
  const digest = createHash('sha256').update(last).digest('hex');
  return {digest, bytes: last.length, state: row.state};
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
function bytesEvidence({bytes, times}: {bytes: Buffer; times: number[]}) {
  const rest = times.slice(1).sort((a, b) => a - b);
  const percentile = (p: number) => rest[Math.ceil(p * rest.length) - 1];
  return {digest: createHash('sha256').update(bytes).digest('hex'), bytes: bytes.length,
    parts: times.length, firstMs: times[0], restP50Ms: percentile(0.50), restP95Ms: percentile(0.95)};
}
const missing = new Set<string>();
function check(side: number, phase: string, digest: string) {
  if (side && !missing.has(phase)) assert.equal(digest, checks.get(phase), phase);
  else checks.set(phase, digest);
}
function work(before: Counters, after: Counters) {
  return Object.fromEntries(['frozen_inputs', 'reconstructions', 'reconstructed_originals',
    'parent_reads', 'lineage_messages', 'statements', 'open_attempts',
    ...Object.keys(after).filter(key => key.startsWith('resume_'))]
    .map(key => [key, after[key] - (before[key] ?? 0)]));
}
const checks = new Map<string, string>();
const millis = (ms: number) => Math.round(ms * 1000) / 1000;
function record(data: object) {
  appendFileSync(output, JSON.stringify(data) + '\n');
}

function observer(host: Host, side: number) {
  const requests: {method: string; start: number; ms: number; conversation?: string; error?: string}[] = [];
  const pending = new Set<object>();
  const time = async <T,>(phase: string, operation: () => Promise<T>,
      describe?: (result: T, ms: number) => Evidence | {firstVisibleMs: number; interactiveMs: number}
        | Promise<{providerMs: number; replyMs: number; actionMs: number; providerRequests: number}>) => {
    const before = await counters(host);
    const from = requests.length;
    const start = performance.now();
    let result: T;
    try {
      result = await operation();
    } catch (error) {
      if (!(error instanceof AppServerRequestError)) throw error;
      const ms = millis(performance.now() - start);
      const delta = work(before, await counters(host));
      note(side, phase, ms, delta.frozen_inputs, delta.reconstructions, error.kind);
      record({side, phase, ms, ...delta, error: error.kind});
      throw error;
    }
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
    const evidence = await describe?.(result, ms);
    if (evidence && 'digest' in evidence) check(side, phase, evidence.digest);
    const rpc = requests.slice(from).filter(request => request.start >= start).map(({start: sent, ...request}) => ({
      ...request, sentMs: millis(sent - start), receivedMs: millis(sent - start + request.ms),
    }));
    const resumeMs = rpc.filter(r => r.method === 'thread/resume').map(r => r.ms);
    note(side, phase, ms, countersDelta.frozen_inputs, countersDelta.reconstructions, countersDelta.parent_reads);
    record({side, phase, ms, settledMs, ...countersDelta, ...evidence, rpc, resumeMs,
      resumeCount: resumeMs.length, resumeTotalMs: millis(resumeMs.reduce((sum, value) => sum + value, 0)),
      subscribeCount: rpc.filter(r => r.method === 'session/subscribe').length,
      checkpointCount: rpc.filter(r => r.method === 'session/checkpoint').length,
      turnStartCount: rpc.filter(r => r.method === 'turn/start').length});
    return result;
  };
  return {time, requests, inFlight: pending};
}
async function audit(host: Host, scope: Scope, side: number, binary: string) {
  const {time} = observer(host, side);
  const summary = await time('rpc/timeline', async () => (await host.client.call('session/traceHistory',
    {...scope, limit: 32}, 'session_trace_history')).page, result => evidence(result.records));
  const timeline = await time('rpc/timeline-warm', async () => (await host.client.call('session/traceHistory',
    {...scope, limit: 32}, 'session_trace_history')).page, result => evidence(result.records));
  assert.deepEqual(timeline.records, summary.records);
  const requests = summary.records.filter(r => r.kind === 'request');
  assert.equal(requests.length, 5);
  for (const row of requests) assert.ok(row.request?.usage);
  assert.ok(summary.records.some(r => r.kind === 'compaction'));
  for (const [label, row] of [['before', requests[0]], ['after', requests.at(-1)!]] as const) {
    const name = 'rpc/' + label + '-';
    const limited = label === 'before' && count === '100000'
      && readFileSync(join(binary, 'revision'), 'utf8').trim() === '48606b7dd14780c9a6258d8429d717669890fd48';
    const probe = async <T,>(phase: string, operation: () => Promise<T>, describe: (result: T) => Evidence) => {
      try {
        return await time(phase, operation, describe);
      } catch (error) {
        if (!limited || !(error instanceof AppServerRequestError) || error.kind !== 'observation_unavailable') throw error;
        missing.add(phase);
      }
    };
    const summary = async () => (await host.client.call('session/traceHistoryDetail',
      {...scope, record_id: row.id}, 'session_trace_history_detail')).page;
    const page = await probe(name + 'summary', summary, result => evidence(result.items));
    const again = await probe(name + 'summary-warm', summary, result => evidence(result.items));
    assert.deepEqual(page?.items, again?.items);
    if (page) assert.equal(page.items[0].identity, row.id);
    const cut = page?.read_cut ?? timeline.read_cut;
    assert.ok(cut);
    const detailDomain = page?.domain ?? 'trace.records.' + row.id.slice(6) + '.detail';
    const domain = detailDomain + '.request.messages';
    const messages = (offset: number) => host.client.call('session/tracePage',
        {...scope, cut, domain, offset, limit: 16}, 'checkpoint_page').then(r => r.page);
    const first = await probe(name + 'first', () => messages(0), result => evidence(result.items));
    const n = Number(first?.total ?? Number(count) + 2);
    const tail = await probe(name + 'last', () => messages(n - 2), result => evidence(result.items));
    if (tail) assert.ok(tail.next_offset == null);
    const read = async (selection: string, index: number, path: string[] = [], client = host.client) => {
      const buffers = [];
      const times: number[] = [];
      let offset = 0;
      for (;;) {
        const start = performance.now();
        const {chunk} = await client.call('session/traceValueRead',
          {...scope, cut, domain: selection, item_offset: index, path, offset, max_bytes: 65536}, 'checkpoint_value_chunk');
        times.push(millis(performance.now() - start));
        assert.equal(chunk.offset, offset);
        const bytes = Buffer.from(chunk.bytes_base64, 'base64');
        assert.ok(bytes.length);
        buffers.push(bytes);
        offset += bytes.length;
        if (buffers.length % 100 === 0) note(side, name + 'stream', offset, chunk.readable_end);
        if (chunk.next_offset == null) {
          assert.equal(offset, chunk.readable_end);
          break;
        }
        assert.equal(chunk.next_offset, offset);
      }
      return {bytes: Buffer.concat(buffers), times};
    };
    const ordinal = label === 'before' ? n - 2 : n - 1;
    const fresh = await observe();
    const cold = await probe(name + 'message-cold', () => read(domain, ordinal, [], fresh.client), bytesEvidence);
    await fresh.shutdown();
    const value = await probe(name + 'message', () => read(domain, ordinal), bytesEvidence);
    assert.deepEqual(value?.bytes, cold?.bytes);
    if (value) assert.ok(value.bytes.includes(label === 'before' ? earlier : original));
    const text = await probe(name + 'field', () => read(domain, ordinal, ['blocks', '0', 'text', 'text']), bytesEvidence);
    if (text) assert.equal(JSON.parse(text.bytes.toString()), label === 'before' ? earlier : original);
    const split = label === 'before' ? await probe(name + 'split', () => read(domain, 100), bytesEvidence) : undefined;
    if (label === 'before') {
      assert.ok(n >= Number(count));
      if (split) assert.ok(split.times.length > 1 && split.bytes.includes('字段内容'.repeat(8000)));
      const native = spawnSync(join(binary, 'tests'), ['--ignored', '--nocapture', '--test-threads=1', 'audit_session_reads'], {
        encoding: 'utf8', timeout: deadline,
        env: {...process.env, RUSTX_MEASURE_SESSION: join(scratch, 'root', 'sessions', scope.session_id, 'store.sqlite'),
          RUSTX_MEASURE_IDENTITY: JSON.stringify({attempt_id: row.location.attempt_id, turn: row.location.step_id,
            retry_number: row.request!.retry_number}),
          RUSTX_MEASURE_SEQUENCE: row.id.slice(6), RUSTX_MEASURE_CONVERSATION: cut.source_cut.read.conversation_id},
      });
      if (native.error) throw native.error;
      const rows = [...native.stdout.matchAll(/NATIVE (\{.*\})/g)];
      if (native.status !== 0) {
        assert.ok(limited, native.stderr);
        assert.match(native.stderr, /native (?:observation source encoding unavailable|source index limit reached|source indexing deadline reached)/);
        assert.equal(rows.length, 1);
        missing.add('native/frozen-detail');
        record({side, phase: 'native/frozen-detail', error: 'observation_unavailable'});
      } else {
        assert.match(native.stdout, /test result: ok. 1 passed/);
        assert.equal(rows.length, 2);
      }
      for (const match of rows) {
        const {phase, before, after, ms, ...rest} = JSON.parse(match[1]);
        check(side, phase, rest.digest);
        note(side, phase, millis(ms), rest.bytes);
        record({side, phase, ms: millis(ms), ...rest, ...work(before, after)});
      }
    } else assert.ok(n < Number(count));
    if (first) record({side, phase: name + 'messages', count: n});
    if (label === 'after' || archive) {
      const full = await probe(name + 'full', () => read(detailDomain, 0), bytesEvidence);
      const repeat = await probe(name + 'full-warm', () => read(detailDomain, 0), bytesEvidence);
      assert.deepEqual(repeat?.bytes, full?.bytes);
      if (!full) continue;
      assert.ok(value);
      const detail = JSON.parse(full.bytes.toString());
      assert.equal(detail.id, row.id);
      assert.equal(detail.request.messages.length, n);
      assert.deepEqual(detail.request.messages[ordinal], JSON.parse(value.bytes.toString()));
      if (split) assert.deepEqual(detail.request.messages[100], JSON.parse(split.bytes.toString()));
      if (label === 'before') {
        assert.ok(full.bytes.includes('axiomledger718') && !full.bytes.includes(original));
      } else {
        assert.ok(full.bytes.includes(observation) && !full.bytes.includes('replaced after the read'));
        assert.ok(full.bytes.includes(original) && !full.bytes.includes(finalAnswer));
      }
    }
  }
}

const webRequire = createRequire(new URL('../../web-console/package.json', import.meta.url));
const {chromium, expect} = webRequire('@playwright/test') as typeof import('@playwright/test');

async function webOpen(browser: import('@playwright/test').Browser, url: string, scope: Scope,
    side: number, host: Host, phase: string, action?: 'trace' | 'edit' | 'fork' | 'send' | 'browse') {
  const {time, requests, inFlight} = observer(host, side);
  const source = phase.slice('web/'.length).split('-')[0];
  const context = await browser.newContext({viewport: {width: 1440, height: 1000}, locale: 'en-US'});
  await context.addInitScript(() => localStorage.setItem('rustx-locale-v1', 'en'));
  const page = await context.newPage();
  page.setDefaultTimeout(deadline);
  const errors: string[] = [];
  const conversation = conversations.get(scope.node_id);
  assert.ok(conversation);
  let idleHistory: boolean | undefined;
  const resumes: string[] = [];
  const originalRequests = (method: string) => requests.filter(r => r.method === method && r.conversation === conversation && !r.error);
  let child: {id: string; sessionId: string} | undefined;
  const starts: string[] = [];
  const transitions: string[] = [];
  let branch: {id: string; nodeId: string} | undefined;
  page.on('pageerror', error => errors.push(error.message));
  page.on('websocket', socket => {
    if (socket.url() !== new URL(fixture.endpoint).href) return;
    const pending = new Map<number, {method: string; start: number}>();
    socket.on('framesent', ({payload}) => {
      const rpc = JSON.parse(payload.toString());
      if (rpc.method && rpc.id != null) {
        const sent = {method: rpc.method, start: performance.now()};
        if (rpc.method === 'thread/resume') resumes.push(rpc.params.threadId);
        if (['turn/steer', 'inbound/queue', 'turn/interrupt', 'thread/start'].includes(rpc.method))
          errors.push('Unexpected execution RPC: ' + rpc.method);
        if (rpc.method === 'turn/start') starts.push(rpc.params.target.conversation_id);
        if (rpc.method === 'session/branch' || rpc.method === 'thread/fork') transitions.push(rpc.params.node_id);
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
      const conversation = result?.target?.conversation_id ?? result?.conversation_id
        ?? result?.checkpoint?.snapshot.conversation_id ?? result?.session?.active_conversation_id ?? result?.page?.read_cut?.conversation_id;
      requests.push({...req, conversation, ms: millis(performance.now() - req.start), error: error?.data?.kind});
      if (error && !(req.method === 'session/history' && error.data?.kind === 'stale_runtime')) {
        errors.push(req.method + ' ' + JSON.stringify(error).slice(0, 200));
      }
      if (req.method === 'session/read' && idleHistory === undefined) idleHistory = typeof result?.idle_history_generation === 'string';
      if (req.method === 'thread/fork') child = result?.thread;
      if (req.method === 'session/branch') branch = result?.thread;
    });
  });
  const button = (name: string) => page.getByRole('button', {name, exact: true});
  const tab = (name: string) => page.getByRole('tab', {name, exact: true});
  const visible = (value: string) => page.getByText(value, {exact: true}).waitFor({state: 'visible'});
  const message = page.getByRole('textbox', {name: 'Message', exact: true});
  const beforeCompaction = source === 'uncompressed';
  const answer = beforeCompaction ? 'Evidence confirmed.' : finalAnswer;
  const painted = (answer: string, session = scope.session_id) => page.evaluate(async ({answer, session, deadline}) => {
    const visible = () => {
      if (!document.querySelector(`button[data-session-id="${CSS.escape(session)}"][aria-current="page"]`)) return false;
      for (const article of document.querySelectorAll('[data-assistant-message]')) {
        if (!article.textContent?.includes(answer)) continue;
        const nodes = document.createTreeWalker(article, NodeFilter.SHOW_TEXT);
        for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
          if (node.textContent?.trim() !== answer ||
              !node.parentElement?.checkVisibility({opacityProperty: true, visibilityProperty: true})) continue;
          const range = document.createRange();
          range.selectNodeContents(node);
          const rect = range.getBoundingClientRect();
          const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
          if (rect.width && rect.height && hit && article.contains(hit)) return true;
        }
      }
      return false;
    };
    const end = performance.now() + deadline;
    let previous = false;
    while (performance.now() < end) {
      await new Promise(requestAnimationFrame);
      const current = visible();
      if (previous && current) return;
      previous = current;
    }
    throw new Error('No visible answer in ' + session + ': ' + answer);
  }, {answer, session, deadline});
  const submissionAction = async (label: string, click: () => Promise<void>, reply: () => Promise<void>) => {
    const gate = source + '-' + label + '-' + side;
    const phase = 'web/' + source + '-' + label;
    const before = (await fixture.control('state')).requestCount;
    await time(phase, async () => {
      const start = performance.now();
      const measureReply = async () => {
        await fixture.gate(gate, deadline);
        const release = performance.now();
        await fixture.release(gate);
        await reply();
        const visible = performance.now();
        return {providerMs: millis(release - start), replyMs: millis(visible - release), actionMs: millis(visible - start)};
      };
      const [timing] = await Promise.all([measureReply(), click()]);
      return timing;
    }, async timing => {
      const providerRequests = (await fixture.control('state')).requestCount - before;
      assert.equal(providerRequests, 1, phase);
      return {...timing, providerRequests};
    });
  };
  const article = page.getByRole('article', {name: 'Your message'}).filter({hasText: beforeCompaction ? uncompressed : original});
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto(url, {waitUntil: 'domcontentloaded'});
    await page.waitForSelector('[data-harness-frame]');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const row = page.locator('button[data-session-id="' + scope.session_id + '"]');
    await row.waitFor();
    assert.equal(await page.locator('[data-assistant-message]').filter({hasText: answer}).count(), 0);
    assert.deepEqual(resumes, []);
    const observed = () => (browseSide === undefined ? idleHistory === true : side === Number(browseSide)) && (source !== 'recovery' || phase === 'web/recovery-warm' && idleHistory === true);
    const checkOpen = () => {
      const attached = !observed();
      assert.deepEqual(resumes, attached ? [conversation] : [], phase);
      assert.deepEqual(starts, []);
      assert.deepEqual(transitions, []);
      for (const method of ['session/checkpoint', 'session/subscribe', 'thread/resume']) {
        const matches = requests.filter(r => r.method === method);
        if (attached) assert.ok(matches.length, phase + ' missing ' + method);
        else assert.equal(matches.length, 0, phase + ' unexpected ' + method);
      }
      for (const rpc of requests) {
        if (!rpc.error && ['session/read', 'session/history', 'session/checkpoint', 'session/subscribe', 'thread/resume',
            'session/traceHistory', 'session/trace'].includes(rpc.method)) assert.equal(rpc.conversation, conversation, rpc.method);
      }
      assert.deepEqual(errors, []);
    };
    await time(phase, async () => {
      const start = performance.now();
      const measureOpen = async () => {
        await painted(answer);
        const firstVisibleMs = millis(performance.now() - start);
        if (source === 'recovery') await visible(interrupted);
        await visible(answer);
        const edit = article.getByRole('button', {name: 'Edit message'});
        await Promise.all([
          expect(message).toBeVisible({timeout: deadline}),
          expect(message).toBeEditable({timeout: deadline}),
          expect(edit).toBeVisible({timeout: deadline}),
          expect(edit).toBeEnabled({timeout: deadline}),
        ]);
        const controlsMs = millis(performance.now() - start);
        assert.notEqual(idleHistory, undefined, 'missing session/read');
        if (browseSide !== undefined && source !== 'recovery') assert.equal(idleHistory, side === Number(browseSide), phase);
        if (!observed()) {
          while (!originalRequests('session/subscribe').length) {
            assert.ok(performance.now() - start < deadline, 'missing subscription');
            await delay(10);
          }
        }
        return {firstVisibleMs, controlsMs, interactiveMs: millis(performance.now() - start), idleHistory, observing: observed()};
      };
      const [timing] = await Promise.all([measureOpen(), row.click()]);
      return timing;
    }, result => result);
    checkOpen();
    if (action === 'browse') {
      const chat = page.getByLabel('Canonical conversation', {exact: true});
      const prefix = phase.replace(/-cold$/, '');
      await expect(button('Load earlier')).toBeEnabled({timeout: deadline});
      await expect(chat).toContainText(original);
      const earliest = () => chat.evaluate(el => {
        const first = /Log record number (\d+), common compiler diagnostic\./.exec(el.innerText);
        return first ? Number(first[1]) : Number.MAX_SAFE_INTEGER;
      });
      const first = await earliest();
      assert.ok(first < Number(count), 'missing seeded history');
      const boundary = requests.length;
      await time(prefix + '-older', async () => {
        await chat.evaluate(el => { el.closest<HTMLElement>('[data-conversation-scroll]')!.scrollTop = 0; });
        await expect.poll(earliest, {timeout: deadline}).toBeLessThan(first);
      });
      assert.ok(requests.slice(boundary).some(r => r.method === 'session/history'));
      await time(prefix + '-timeline', async () => {
        await tab('Trajectory').click();
        const ledger = page.getByRole('table', {name: 'Trace ledger', exact: true});
        await ledger.locator('[data-request-owner]').last().waitFor();
        await ledger.locator('[data-kind="tool"]').filter({hasText: 'observation.txt'}).first().waitFor();
      });
      assert.ok(originalRequests(observed() ? 'session/traceHistory' : 'session/trace').length, phase + ' missing timeline read');
      checkOpen();
    }
    if (action === 'send') {
      await message.fill(submission);
      const send = button('Send');
      await expect(send).toBeEnabled({timeout: deadline});
      await submissionAction('send', () => send.click(), () => painted(submittedAnswer));
      await visible(submission);
      await visible(submittedAnswer);
      await expect(message).toBeEditable({timeout: deadline});
      assert.deepEqual(starts, [conversation]);
      assert.deepEqual(resumes, [conversation]);
      assert.equal(originalRequests('session/subscribe').length, 1);
      assert.deepEqual(transitions, []);
      assert.equal(branch, undefined);
      assert.equal(child, undefined);
    }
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
      checkOpen();
    }
    if (action === 'fork') {
      const before = (await fixture.control('state')).requestCount;
      await time('web/fork', async () => {
        await button('Branch into a new Session').last().click();
        await page.locator('button[data-session-id][aria-current="page"]:not([data-session-id="' + scope.session_id + '"])').waitFor();
        assert.ok(child && child.sessionId !== scope.session_id);
        await painted(finalAnswer, child.sessionId);
        await visible('Saved observation verified.');
        await expect(message).toBeEditable({timeout: deadline});
      });
      assert.equal((await fixture.control('state')).requestCount, before);
      assert.deepEqual(transitions, [scope.node_id]);
      assert.deepEqual(resumes, [conversation, child?.id]);
      assert.deepEqual(starts, []);
    }
    if (action === 'edit') {
      await article.getByRole('button', {name: 'Edit message'}).click();
      await article.getByRole('textbox').fill(edit);
      const regenerate = () => {
        assert.ok(branch?.id);
        const owner = '[' + JSON.stringify(branch.id) + ',';
        return page.locator(`[data-turn-tail^=${JSON.stringify(owner)}]`)
          .getByRole('button', {name: 'Regenerate', exact: true});
      };
      for (const [label, reply] of [
        ['edit', 'Revised version ready.'],
        ['retry', 'Regenerated version ready.'],
      ] as const) {
        const parent = branch?.nodeId ?? scope.node_id;
        const control = label === 'edit' ? page.locator('article form').getByRole('button', {name: 'Retry', exact: true}) : regenerate();
        await expect(control).toBeEnabled({timeout: deadline});
        await submissionAction(label, () => control.click(), () => painted(reply));
        await expect(regenerate()).toBeEnabled({timeout: deadline});
        assert.ok(branch && branch.nodeId !== parent && branch.nodeId !== scope.node_id);
        assert.deepEqual(resumes, [conversation, ...starts]);
        assert.equal(transitions.at(-1), parent);
        assert.equal(starts.at(-1), branch.id);
        assert.equal(starts.length, label === 'edit' ? 1 : 2);
        assert.equal(transitions.length, starts.length);
        await visible(edit);
        await expect(page.getByText(finalAnswer, {exact: true})).toHaveCount(0);
      }
    }
    for (const [i, item] of requests.entries()) {
      if (item.error) assert.ok(requests.slice(i + 1).some(r => r.method === item.method && !r.error), item.method);
    }
    assert.deepEqual(errors, []);
  } catch (error) {
    console.error(phase, errors, requests.slice(-9));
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
  const reset = async (name: string, binary: string, side?: number) => {
    let start = 0;
    await fixture.restartApp(() => {
      selectBuild(binary);
      rmSync(sessions, {recursive: true});
      cpSync(join(scratch, name, 'sessions'), sessions, {recursive: true});
      start = performance.now();
    });
    const ms = millis(performance.now() - start);
    const host = await observe();
    if (side !== undefined) record({side, phase: 'start/' + name, ms, ...work({}, await counters(host))});
    return host;
  };
  try {
    await save('root');
    savedRequests(root);
    const {leaf, originalId} = await branches(root);
    await save('leaf');
    await crash(await reset('root', seedBuild), root);
    record({count: Number(count), browser: browser.version(), archive, browseSide,
      builds: [left, right, seedBuild].map(directory => readFileSync(join(directory, 'revision'), 'utf8').trim())});
    for (const [side, binary] of [left, right].entries()) {
      const before = (await fixture.control('state')).requestCount;
      let host = await reset('crash', binary, side);
      await webOpen(browser, url, root, side, host, 'web/recovery-cold');
      await observer(host, side).time('rpc/recovery', () => verifyRecovery(host, root), result => result);
      await webOpen(browser, url, root, side, host, 'web/recovery-warm');
      assert.equal((await fixture.control('state')).requestCount, before);
      await host.shutdown();
      host = await reset('uncompressed', binary, side);
      await webOpen(browser, url, root, side, host, 'web/uncompressed-cold');
      await webOpen(browser, url, root, side, host, 'web/uncompressed-warm');
      await host.shutdown();
      host = await reset('root', binary);
      await audit(host, root, side, binary);
      await host.shutdown();
      host = await reset('root', binary, side);
      await webOpen(browser, url, root, side, host, 'web/root-cold', 'trace');
      await webOpen(browser, url, root, side, host, 'web/root-warm', 'fork');
      assert.equal((await lastResponse(host, root)).closing_message_id, originalId);
      await host.shutdown();
      host = await reset('root', binary);
      await webOpen(browser, url, root, side, host, 'web/root-for-edit', 'edit');
      assert.equal((await lastResponse(host, root)).closing_message_id, originalId);
      await host.shutdown();
      host = await reset('leaf', binary, side);
      await webOpen(browser, url, leaf, side, host, 'web/leaf-cold');
      await webOpen(browser, url, leaf, side, host, 'web/leaf-warm', 'edit');
      assert.equal((await lastResponse(host, leaf)).closing_message_id, originalId);
      await host.shutdown();
      for (const image of ['uncompressed', 'root', 'leaf', 'crash']) {
        const source = image === 'crash' ? 'recovery' : image;
        host = await reset(image, binary);
        const beforeSend = (await fixture.control('state')).requestCount;
        await webOpen(browser, url, image === 'leaf' ? leaf : root, side, host, 'web/' + source + '-before-send', 'send');
        assert.equal((await fixture.control('state')).requestCount, beforeSend + 1);
        await host.shutdown();
      }
    }
    if (browseSide !== undefined) for (const [side, binary] of [left, right].entries()) {
      const host = await reset('leaf', binary);
      const before = (await fixture.control('state')).requestCount;
      try {
        await webOpen(browser, url, leaf, side, host, 'web/browse-leaf-cold', 'browse');
        await webOpen(browser, url, leaf, side, host, 'web/browse-leaf-warm', 'browse');
        assert.equal((await fixture.control('state')).requestCount, before);
      } finally {
        await host.shutdown();
      }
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
