import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { setTimeout } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { AppServerHost } from '../tui/src/app-server/host.ts';

const rpcLog = process.env.RUSTX_TEST_INPUT_RPC_LOG;
if (rpcLog) {
  const send = WebSocket.prototype.send;
  WebSocket.prototype.send = function (data) {
    if (typeof data === 'string') {
      const { method, params } = JSON.parse(data);
      if (method && params?.domain?.includes('.detail.request.')) {
        appendFileSync(rpcLog, JSON.stringify({ method, domain: params.domain, offset: params.offset }) + '\n');
      }
    }
    return send.call(this, data);
  };
} else if (import.meta.main) {
  await verify(process.argv[2]);
}

async function verify(stateFile) {
  assert.ok(stateFile, 'Usage: node test-support/verify-trajectory-input-tui.mjs <state.json>');
  const state = JSON.parse(readFileSync(stateFile, 'utf8'));
  assert.ok(['web_compaction', 'blocking_compaction', 'proactive_compaction'].includes(state.scenario));
  const out = resolve('artifacts/verify-rustx', state.runId, 'tui');
  mkdirSync(out, { recursive: true });
  const log = resolve(out, 'request-reads.jsonl');
  writeFileSync(log, '');
  const socket = `rustx-tui-${randomUUID()}`;
  const tmux = (...args) => execFileSync('tmux', ['-L', socket, ...args], { encoding: 'utf8' });
  const keys = (...args) => tmux('send-keys', '-t', 'console', ...args);
  const command = text => { keys('-l', text); keys('Enter'); };
  async function expect(name, text, forbidden) {
    const deadline = Date.now() + 15000;
    let screen;
    do {
      screen = tmux('capture-pane', '-t', 'console', '-p');
      if (screen.includes(text) && (!forbidden || !screen.includes(forbidden))) {
        writeFileSync(resolve(out, `${name}.txt`), screen);
        return screen;
      }
      await setTimeout(50);
    } while (Date.now() < deadline);
    writeFileSync(resolve(out, `${name}.failed.txt`), screen);
    throw Error(`Expected ${JSON.stringify(text)} in ${name}`);
  }
  async function control(path, method = 'GET') {
    const response = await fetch(`${state.providerControl}/${path}`, { method, signal: AbortSignal.timeout(25000) });
    assert.ok(response.ok, `${method} ${path}: ${response.status}`);
    return response.json();
  }
  const host = await AppServerHost.connectRemote({ endpoint: state.endpoint, token: readFileSync(state.tokenFile, 'utf8').trim() });
  let launched = false;
  try {
    const { session: created } = await host.createSession({ cwd: state.workspaceA });
    const session = await host.attach(created.id);
    async function counts() {
      const { records, choices } = await session.requestChoices();
      return { provider: (await control('requests')).requests.length, primary: choices.length, tool: records.filter(row => row.kind === 'tool').length };
    }
    tmux('new-session', '-d', '-s', 'console', '-x', '88', '-y', '36', 'env', `RUSTX_TEST_INPUT_RPC_LOG=${log}`,
      process.execPath, '--import', fileURLToPath(import.meta.url), 'tui/src/main.ts', '--connect', state.endpoint,
      '--workspace', state.workspaceA, '--token-file', state.tokenFile, '--session', created.id);
    launched = true;
    await expect('start', 'Idle');
    if (state.scenario !== 'web_compaction') {
      const background = state.scenario === 'proactive_compaction';
      const submit = text => session.submitInbound([{ type: 'text', text }]);
      const gate = name => control(`observations/await?kind=gate_reached&name=${name}&timeoutMs=20000`);
      const release = name => control(`gates/${name}/release`, 'POST');
      await submit('parser history ' + 'Preserve historical facts. '.repeat(512));
      await expect('history', 'History recorded.');
      await expect('history-idle', 'Idle', 'Running');
      await submit('new constraint ' + 'x'.repeat(background ? 64000 : 72000));
      await gate('pressure-summary');
      await expect('working', background ? 'Summarizing previous context' : 'Compacting context before continuing', 'Using compacted context');
      if (background) {
        await gate('pressure-primary');
        await release('pressure-primary');
        await expect('continuing', 'Foreground continued.', 'Using compacted context');
      }
      assert.equal((await session.requestChoices()).choices.some(choice => choice.request.compaction_adoption), false);
      await release('pressure-summary');
      if (background) {
        await expect('settled', 'Idle', 'Summarizing previous context');
        await submit('Continue offline');
      }
      await expect('adoption', 'Adopted offline plan.');
      await expect('boundary', 'Using compacted context');
      assert.equal(readFileSync(log, 'utf8'), '');
      const before = await counts();
      const { choices } = await session.requestChoices();
      assert.deepEqual(choices.map(choice => !!choice.request.compaction_adoption), background ? [true, false, false] : [true, false]);
      const link = '/context input ' + choices[0].record.id;
      await expect('exact-link', link);
      command(link);
      await expect('adopted', 'Context · After compaction');
      keys('Down', 'Down', 'Enter');
      await expect('role', 'Source · user');
      keys('Enter');
      await expect('summary', 'Keep parser tests offline.');
      keys('Escape');
      await expect('closed', 'Idle');
      assert.deepEqual(await counts(), before);
      assert.equal(before.provider, background ? 4 : 3);
      assert.equal(before.tool, 0);
      writeFileSync(resolve(out, 'side-effects.json'), JSON.stringify({ session: created.id, before, after: await counts(), owner: choices[0].record.id, collapsedBodyReads: 0 }, null, 2));
      console.log(out, before);
      return;
    }
    command('/context input');
    await expect('empty', 'No model requests yet.');
    keys('Escape');
    await session.submitInbound([{ type: 'text', text: 'compaction-evidence-435 ' + 'Preserve historical facts. '.repeat(512) }]);
    await expect('first-reply', 'Original context ready.');
    command('/compact');
    await control('observations/await?kind=gate_reached&name=manual-summary&timeoutMs=20000');
    await expect('manual-running', 'Compacting context');
    await control('gates/manual-summary/release', 'POST');
    await expect('manual-complete', 'Compaction complete');
    assert.equal(readFileSync(log, 'utf8'), '');
    command('/context input');
    await expect('first-input', 'Request input · Turn');
    keys('Enter');
    await expect('frozen-system', 'You are an expert coding assistant');
    await session.submitInbound([{ type: 'text', text: 'compaction-evidence-435 Continue with the supplied fact.' }]);
    assert.match(await expect('pinned-system', 'Response needed'), /You are an expert coding assistant/);
    keys('Escape');
    await expect('pending-question', '╭─ Human input');
    keys('Escape');
    await expect('collapsed', 'Enter Steer', '╭─ Human input');
    const before = await counts();
    command('/context input');
    await expect('adopted', 'Context · After compaction');
    keys('Down', 'Down', 'Enter');
    await expect('original-role', 'Source · user');
    keys('Enter');
    await expect('summary', 'The user supplied');
    tmux('resize-window', '-t', 'console', '-x', '48', '-y', '24');
    await expect('narrow', 'compaction-evidence-435');
    keys('h');
    await expect('choose', 'Choose request');
    keys('Down', 'Enter');
    await expect('older-input', 'Request input · Turn');
    keys('Enter');
    await expect('older-system', 'expert coding assistant');
    const reads = readFileSync(log, 'utf8');
    keys('Left');
    await expect('back', 'Request input · Turn');
    keys('Enter');
    await expect('reopened-system', 'expert coding assistant');
    assert.equal(readFileSync(log, 'utf8'), reads);
    keys('Escape');
    await expect('closed', 'Enter Steer', '╭─ System');
    const after = await counts();
    assert.deepEqual(before, { provider: 3, primary: 2, tool: 1 });
    assert.deepEqual(after, before);
    writeFileSync(resolve(out, 'side-effects.json'), JSON.stringify({ session: created.id, before, after, collapsedBodyReads: 0 }, null, 2));
    console.log(out, after);
  } finally {
    try { if (launched) tmux('kill-session', '-t', 'console'); }
    finally { host.client.close(); }
  }
}
