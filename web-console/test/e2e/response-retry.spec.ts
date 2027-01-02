import { AppServerClient } from '../../src/client/app-server';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { mkdirSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test, expect } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { choose, connectRemote, createBoundSession, openEmptySession, openExistingSession } from './shell-actions';
import { wireProbe } from './wire-probe';
import { attemptOwnerKey } from '../../../protocol/app-server/attempt-identity';

import type { CompletedResponseView } from '../../../protocol/app-server/v110';

for (const [width, zh] of [[1440, false], [390, true]] as const) {
  test(`message Retry removes the old reply immediately and keeps a resident reading surface ${width}`, async ({ page }) => {
    const fixture = await startDogfood('web_response_retry'), wire = await wireProbe(page);
    let passed = false;
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
    let sessionId: string;
    const message = page.getByRole('textbox', { name: zh ? '消息' : 'Message', exact: true });
    const settled = async (previousAttempt?: string) => {
      const target = await wire.attachedTarget(sessionId);
      let attemptId: string | undefined, response: CompletedResponseView | undefined;
      await expect.poll(() => {
        const snapshot = wire.projection(target);
        const attempt = snapshot?.attempt;
        if (!snapshot || !attempt?.attempt_id || attempt.phase.type !== 'settled' || attempt.attempt_id === previousAttempt) return false;
        attemptId = attempt.attempt_id;
        response = snapshot.transcript.entries?.find(entry =>
            entry.completed_response?.origin.conversation_id === target.conversation_id
            && entry.completed_response?.origin.attempt_id === attemptId)?.completed_response ?? undefined;
        return !!response;
      }).toBe(true);
      if (!attemptId || !response) throw new Error('The settled response lacks its native action coordinates.');
      return { attemptId, response };
    };
    const send = async (text: string) => { await message.fill(text); await page.getByRole('button', { name: zh ? '发送' : 'Send', exact: true }).click(); };
    try {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
      await page.emulateMedia({ reducedMotion: 'reduce' });
      await page.addInitScript(dark => localStorage.setItem('rustx-appearance-v1', dark ? 'dark' : 'light'), zh);
      await routeWorkspaceHost(page, fixture); await page.goto('/');
      await expect(page).toHaveTitle(/rustX/);
      await connectRemote(page, fixture.endpoint, fixture.token); sessionId = await openEmptySession(page, fixture, 'Workspace A');
      if (zh) {
        await page.getByRole('button', { name: 'Settings', exact: true }).click();
        await choose(page.getByRole('region', { name: 'Settings', exact: true }), 'Language', '中文');
        await page.getByRole('button', { name: '主页' }).click();
      }
      await send('Earlier question'); await expect(page.getByText('Earlier answer stays.', { exact: true })).toBeVisible(); const earlier = await settled();
      await expect(page.locator('.chat-reading-surface [data-system-change]')).toHaveCount(0);
      await send('Retry this question'); await expect(page.getByRole('heading', { name: 'Original response' })).toBeVisible(); const original = await settled(earlier.attemptId);
      await expect(page.getByText('Old reply to replace.', { exact: true })).toBeVisible();
      const surface = await page.locator('.chat-reading-surface').elementHandle(), editor = await message.elementHandle();
      const retry = page.locator(`[data-turn-tail=${JSON.stringify(attemptOwnerKey(original.response.origin))}]`)
        .getByRole('button', { name: zh ? '重新生成' : 'Regenerate', exact: true });
      expect(original.response.retry_locator).toBeTruthy();
      await expect(retry).toBeVisible();
      wire.holdNext('session/submitBranch');
      await retry.click();
      await expect.poll(wire.held).toBe(1);
      expect(wire.responses.find(row => row.method === 'session/submitBranch')?.result).toMatchObject({ type: 'branch_accepted' });
      const branches = wire.requests.filter(request => request.method === 'session/submitBranch');
      expect(branches).toHaveLength(1);
      expect(branches[0].params).toMatchObject({
        boundary: original.response.retry_locator,
        surface_revision: original.response.surface_revision,
        correlation: expect.any(String),
      });
      await expect(page.getByRole('heading', { name: 'Original response' })).toHaveCount(0);
      await expect(page.getByText('Retry this question', { exact: true })).toHaveCount(1);
      await expect(page.locator('[data-chat-running]')).toHaveCount(1);
      await expect(page.getByLabel(zh ? '会话状态' : 'Session status', { exact: true })).toContainText(zh ? '正在准备重新生成…' : 'Preparing a new response…');
      await expect(page.getByText(zh ? '连接已中断' : 'Connection interrupted', { exact: true })).toHaveCount(0);
      await expect(page.getByText(zh ? '准备好接受任务' : 'Ready for a task', { exact: true })).toHaveCount(0);
      await page.evaluate(() => {
        const frames: { old: boolean; input: boolean; previous: boolean; surface: boolean; editor: boolean; disconnected: boolean }[] = [];
        const surface = document.querySelector('.chat-reading-surface'), editor = document.querySelector('[data-resident-composer] textarea');
        const state = { active: true, frames };
        (window as any).__retryProbe = state;
        const sample = () => {
          const text = surface?.textContent ?? '';
          frames.push({ old: text.includes('Old reply to replace.'), input: text.includes('Retry this question'), previous: text.includes('Earlier answer stays.'), surface: !!surface?.isConnected, editor: !!editor?.isConnected, disconnected: /Connection interrupted|连接已中断/.test(document.body.textContent ?? '') });
          if (state.active) requestAnimationFrame(sample);
        };
        requestAnimationFrame(sample);
      });
      await page.screenshot({ path: `/tmp/rustx-retry-pending-${width}.png` });
      await fixture.gate('replay-request');
      {
        const next = 'thread/resume';
        wire.holdNext(next); wire.releaseHeld(); await expect.poll(wire.held).toBe(1);
        await expect(page.getByRole('heading', { name: 'Original response' })).toHaveCount(0);
        await expect(page.getByText('Retry this question', { exact: true })).toHaveCount(1);
        await expect(page.getByLabel(zh ? '会话状态' : 'Session status', { exact: true })).toContainText(zh ? '正在准备重新生成…' : 'Preparing a new response…');
        await expect(page.getByText(zh ? '连接已中断' : 'Connection interrupted', { exact: true })).toHaveCount(0);
        expect(await surface!.evaluate(node => node.isConnected)).toBe(true);
        expect(await editor!.evaluate(node => node.isConnected)).toBe(true);
        await page.screenshot({ path: `/tmp/rustx-retry-handoff-${width}.png` });
      }
      wire.releaseHeld();
      await expect(page.locator('[data-chat-running]')).toHaveCount(1);
      await fixture.release('replay-request'); await fixture.gate('replay-streaming');
      await expect(page.getByRole('heading', { name: 'New response' })).toBeVisible();
      await expect(page.getByText('Generating the replacement.', { exact: true })).toBeVisible();
      await page.screenshot({ path: `/tmp/rustx-retry-streaming-${width}.png` });
      await fixture.release('replay-streaming'); await expect(page.getByText('Replacement complete.', { exact: true })).toBeVisible(); await settled(original.attemptId);
      await expect(page.locator('[data-chat-running]')).toHaveCount(0);
      await expect(page.getByRole('heading', { name: 'Original response' })).toHaveCount(0);
      await expect(page.getByText('Retry this question', { exact: true })).toHaveCount(1);
      const frames = await page.evaluate(() => { const state = (window as any).__retryProbe; state.active = false; return state.frames as {old: boolean; input: boolean; previous: boolean; surface: boolean; editor: boolean; disconnected: boolean}[]; });
      expect(frames.length).toBeGreaterThan(0);
      expect(frames.every(frame => !frame.old && frame.input && frame.previous && frame.surface && frame.editor && !frame.disconnected)).toBe(true);
      expect(wire.requests.filter(request => request.method === 'session/submitBranch')).toHaveLength(1);
      expect(wire.requests.filter(request => request.method === 'turn/start')).toHaveLength(2);
      expect(wire.requests.filter(request => ['session/editorRead', 'session/switchNode', 'session/branch'].includes(request.method))).toHaveLength(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await expect(page.locator('vite-error-overlay')).toHaveCount(0); expect(errors).toEqual([]);
      passed = true;
    } finally { await page.close(); await fixture.stop(passed); }
  });
}

test('a lost retry acknowledgement leaves one running turn and reconnect only reads its receipt', async ({ page }) => {
  const fixture = await startDogfood('web_response_retry'), wire = await wireProbe(page);
  let passed = false;
  let terminal: AppServerHost | undefined;
  try {
    terminal = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const id = await openEmptySession(page, fixture, 'Workspace A');
    for (const [prompt, answer] of [['Earlier question', 'Earlier answer stays.'], ['Retry this question', 'Old reply to replace.']]) {
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill(prompt);
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      await expect(page.getByText(answer, { exact: true })).toBeVisible();
    }
    const original = await terminal.readSession(id);
    wire.loseNext('session/submitBranch');
    await page.getByRole('button', { name: 'Regenerate', exact: true }).last().click();
    await expect.poll(wire.lost).toBe(1);
    await fixture.gate('replay-request');
    const running = await terminal.attach(id);
    expect(running.nodeId).not.toBe(original.active_node);
    await expect(terminal.openNode(id, original.active_node)).rejects.toMatchObject({ kind: 'invalid_state' });
    const { boundaries, surfaceRevision } = await running.boundaries();
    await expect(terminal.branchSession(id, running.nodeId!, surfaceRevision, boundaries[0].locator)).rejects.toThrow(/busy/i);
    expect((await terminal.readSession(id)).active_node).toBe(running.nodeId);
    expect(running.controlReady).toBe(true);

    // A second Web connection may read the old node while the selected one
    // runs. An explicit switch must leave that live source controllable.
    const reader = new AppServerClient();
    try {
      reader.setSessionAdmission(async (session, current) => session === id ? { current, validate: async () => current() } : false);
      await reader.connect(fixture.endpoint, fixture.token);
      await reader.attach(id, running.nodeId);
      const history = await reader.request({ method: 'session/history', params: {
        session_id: id, node_id: original.active_node, at: { type: 'latest' }, limit: 32,
      } }, 'session_history');
      expect(history.conversation_id).toBe(original.active_conversation_id);
      expect(JSON.stringify(history.window.page)).toContain('Old reply to replace.');
      const source = reader.target(id);
      await expect(reader.switchNode(id, original.active_node)).rejects.toMatchObject({ error: { data: { kind: 'invalid_state' } } });
      expect(reader.target(id)).toEqual(source);
      expect(reader.isAttachmentControlCurrent(id, reader.getSnapshot().views[id].attachmentObservation)).toBe(true);
    } finally { reader.disconnect(); }
    await fixture.release('replay-request');
    await fixture.gate('replay-streaming');
    await fixture.release('replay-streaming');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.getByText('Replacement complete.', { exact: true })).toBeVisible({ timeout: 20_000 });
    await expect.poll(() => running.state.attempt?.phase.type).toBe('settled');
    expect(JSON.stringify(running.state.transcript)).toContain('Replacement complete.');
    const previous = await terminal.openNode(id, original.active_node);
    expect(JSON.stringify(previous.state.transcript)).toContain('Old reply to replace.');
    expect(JSON.stringify(previous.state.transcript)).not.toContain('Replacement complete.');
    await page.reload();
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.getByText('Old reply to replace.', { exact: true })).toBeVisible();
    const submissions = wire.requests.filter(request => request.method === 'session/submitBranch');
    expect(submissions).toHaveLength(1);
    expect(wire.requests.filter(request => request.method === 'session/branchReceipt').map(request => request.params))
      .toEqual([{ session_id: id, correlation: submissions[0].params.correlation }]);
    expect(wire.requests.filter(request => request.method === 'turn/start')).toHaveLength(2);
    expect((await fixture.control('requests')).requests).toHaveLength(3);
    passed = true;
  } finally { await terminal?.shutdown(); await page.close(); await fixture.stop(passed); }
});

test('prompt hook denial keeps the source and an allowed retry consumes one gate', async ({ page }) => {
  const fixture = await startDogfood('web_response_retry'), wire = await wireProbe(page);
  let passed = false;
  try {
    const hooks = join(fixture.fixtureHome, 'rustx/.agents/hooks');
    mkdirSync(hooks, {recursive:true});
    writeFileSync(join(hooks, 'retry.toml'), `phase = "user_prompt_submit"
deadline_seconds = 10
[handler]
type = "command"
argv = ["/bin/sh", "-c", """cat >/dev/null && echo ran >> prompt-runs
if test -f deny-retry; then
  printf '%s' '{"version":1,"result":{"decision":"deny","reason":"Retry denied by fixture"}}'
else
  printf '%s' '{"version":1,"result":{"decision":"allow"}}'
fi"""]
`);
    const id = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, id);
    for (const [prompt, answer] of [['Earlier question', 'Earlier answer stays.'], ['Retry this question', 'Old reply to replace.']]) {
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill(prompt);
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      await expect(page.getByText(answer, { exact: true })).toBeVisible();
    }
    const retry = page.getByRole('button', { name: 'Regenerate', exact: true }).last();
    const block = join(fixture.workspaceA, 'deny-retry');
    const runs = () => readFileSync(join(fixture.workspaceA,'prompt-runs'), 'utf8').trim().split('\n').length;
    const source = await wire.attachedTarget(id);
    expect(runs()).toBe(2);
    writeFileSync(block, '');
    await retry.click();
    await expect.poll(runs).toBe(3);
    await expect(page.getByText('Old reply to replace.', { exact: true })).toBeVisible();
    expect((await fixture.control('requests')).requests).toHaveLength(2);
    await expect(retry).toBeEnabled();
    expect(wire.notifications.filter(row => row.method === 'session/closed')).toHaveLength(0);
    expect(await wire.attachedTarget(id)).toEqual(source);
    expect((await wire.read('session/checkpoint', source)).checkpoint.snapshot.attempt?.phase.type).toBe('settled');
    unlinkSync(block);
    await retry.click();
    await fixture.gate('replay-request');
    await fixture.release('replay-request');
    await fixture.gate('replay-streaming');
    await fixture.release('replay-streaming');
    await expect(page.getByText('Replacement complete.', { exact: true })).toBeVisible();
    expect(runs()).toBe(4);
    expect(wire.responses.filter(row => row.method === 'session/submitBranch' && row.result?.type === 'branch_accepted')).toHaveLength(1);
    passed = true;
  } finally { await page.close(); await fixture.stop(passed); }
});
