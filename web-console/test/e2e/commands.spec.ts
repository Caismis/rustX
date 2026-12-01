import { selectedSessionId, selectedCheckpoint } from './shell-actions';
import { wireProbe } from './wire-probe';
import { openEmptySession } from './shell-actions';
import { connectRemote } from './shell-actions';
import { expectSettled } from './shell-actions';
import { sessionTree } from './shell-actions';
import { connectionAction } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';
import { test, expect } from '@playwright/test';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood } from './dogfood-server';

test('typed selectors, native upload-bearing retry branch, original lineage and independent Fork', async ({ page }) => {
  const fixture = await startDogfood('web_commands');
  const wire = await wireProbe(page);
  let passed = false;
  let phase = 'original turn setup';
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()); });
  const message = page.getByRole('textbox', { name: 'Message', exact: true });
  const snapshot = async () => (await selectedCheckpoint(page, wire)).snapshot;
  const command = async (name: string) => { await message.fill(`/${name}`); await expect(page.getByRole('listbox', { name: 'Commands' }).getByRole('option').first()).toBeVisible(); await message.press('Enter'); return page.getByRole('dialog', { name: `/${name}`, exact: true }); };
  const settled = () => expectSettled(page, wire);
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/'); await expect(page).toHaveTitle(/rustX/);
    await connectRemote(page, fixture.endpoint, fixture.token);
    await expect(page.getByLabel('Access token')).toBeHidden();
    await openEmptySession(page, fixture, 'Workspace A');
    await expect(message).toBeEnabled();
    expect((await snapshot()).conversation_id).toMatch(/^conv_/);
    const originalId = await selectedSessionId(page);
    const originalConversation = (await snapshot()).conversation_id;
    await message.fill('/model');
    let popup = page.locator('[data-model-picker]');
    await popup.getByRole('combobox', { name: 'Search models…' }).fill('second');
    await popup.getByRole('option', { name: /fixture\/second-model/ }).click();
    await expect(popup).toHaveCount(0); await expect(message).toHaveValue('');
    await expect.poll(async () => (await snapshot()).model?.configured.model).toBe('fixture/second-model');
    popup = await command('tools');
    // The modal dialog inerts the composer behind it, so the cleared draft
    // cannot be queried by role while the dialog is open; the textarea is
    // still in the document. The wait itself is load-bearing: consuming the
    // command input completes only once the panel's read settles.
    await expect(popup).toBeVisible();
    await expect(page.locator('[data-composer-card] textarea')).toHaveValue('');
    await popup.getByRole('button', { name: 'Close dialog' }).click();
    await message.fill('/model'); popup = page.locator('[data-model-picker]'); await popup.getByRole('combobox', { name: 'Search models…' }).press('Escape');
    await expect(popup).toHaveCount(0); await expect(message).toBeFocused();
    await expect(message).toHaveValue('/model');
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expect.poll(async () => (await snapshot()).model?.configured.model).toBe('fixture/second-model');
    await message.fill('/not-a-command'); await message.press('Enter');
    await expect(page.getByRole('alert')).toContainText('Unsupported command');
    await expect(message).toHaveValue('/not-a-command');
    await message.fill('Regenerate my uploaded note');
    await page.getByLabel('Attach files').setInputFiles({ name: 'note.txt', mimeType: 'text/plain', buffer: Buffer.from('Owned by native Session') });
    await expect(page.locator('[data-attachment-state=ready]')).toBeVisible();
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Original native answer', { exact: true })).toBeVisible(); await settled();
    const usageButton = page.getByRole('button', { name: 'Usage 120 token', exact: true });
    // The inherited response keeps its exact native usage across every lineage.
    const usageDetails = async () => {
      await usageButton.click();
      const detail = page.getByRole('dialog', { name: 'Turn usage', exact: true });
      const text = await detail.locator('[data-turn-usage-details]').innerText();
      await page.keyboard.press('Escape'); await expect(detail).toHaveCount(0);
      return text;
    };
    await expect(usageButton).toBeVisible();
    await usageButton.click();
    const usageDetail = page.getByRole('dialog', { name: 'Turn usage', exact: true });
    await expect(usageDetail.getByText('Output', { exact: true })).toBeVisible();
    await expect(usageDetail.getByText('20 token', { exact: true })).toBeVisible();
    await expect(usageDetail.getByText('Cached input', { exact: true })).toHaveCount(0);
    await page.keyboard.press('Escape'); await expect(usageDetail).toHaveCount(0);
    const originalUsage = await usageDetails();
    phase = 'regenerating the completed response';
    // A completed response names its exact boundary: Regenerate runs on the click.
    await page.getByRole('button', { name: 'Regenerate', exact: true }).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    phase = 'awaiting validated retry provider request (branch → switchNode → attach → inbound/queue)';
    await test.step('native retry reaches the provider with validated editor content', async () => {
      // The gate is reached only after the real provider validates model, native
      // upload-bearing input and absence of old output. Its existing deadline is
      // deadlock protection, not a five-second budget for the entire transition.
      expect(await fixture.gate('retry-request-reached')).toMatchObject({ kind: 'gate_reached', name: 'retry-request-reached', requestIndex: 1 });
      phase = 'validated retry request reached; checking attached native lineage while provider is parked';
      expect(await selectedSessionId(page)).toBe(originalId);
      await expect.poll(async () => (await snapshot()).conversation_id).not.toBe(originalConversation);
      expect(await selectedSessionId(page)).toBe(originalId);
      expect((await snapshot()).conversation_id).not.toBe(originalConversation);
      await expect(page.getByLabel('Session status')).toHaveCount(0);
    await expect(page.getByRole('status').filter({ hasText: 'Deep diving' }).first()).toBeVisible();
      await expect(page.getByText('Regenerated native answer', { exact: true })).toHaveCount(0);
    });
    phase = 'validated retry request reached; awaiting provider output and canonical settlement';
    await fixture.release('retry-request-reached');
    await expect(page.getByText('Regenerated native answer', { exact: true })).toBeVisible(); await settled();
    phase = 'retry settled; verifying original lineage and independent Fork';
    const transcript = page.getByLabel('Canonical conversation');
    await expect(transcript.getByText('Original native answer', { exact: true })).toHaveCount(0);
    await expect(transcript.getByText('Regenerate my uploaded note', { exact: true })).toHaveCount(1);
    await page.screenshot({ path: 'test-results/commands-retry-desktop.png' });
    const beforeRestore = wire.responses.length;
    await sessionTree(page);
    await page.getByRole('dialog', { name: 'Session tree', exact: true }).getByRole('option').filter({ hasText: originalConversation }).click();
    await expect(transcript.getByText('Original native answer', { exact: true })).toBeVisible();
    await expect(transcript.getByText('Regenerated native answer', { exact: true })).toHaveCount(0);
    // The original history may render while its new attachment is still being
    // installed. Wait for the native cut and for the action to settle within
    // the conversation panel before clicking, rather than clicking a moving
    // control during the tree-to-conversation layout handoff.
    await expect.poll(() => wire.responses.slice(beforeRestore).some(({ method, result }) =>
      method === 'thread/resume' && result?.type === 'attached' &&
      result.target.session_id === originalId && result.target.conversation_id === originalConversation
    )).toBe(true);
    expect((await snapshot()).conversation_id).toBe(originalConversation);
    const fork = page.getByRole('button', { name: 'Branch into a new Session', exact: true });
    await expect(fork).toBeEnabled();
    await fork.scrollIntoViewIfNeeded();
    await expect.poll(() => fork.evaluate(async button => {
      const rect = () => { const box = button.getBoundingClientRect(); return [box.left, box.top, box.width, box.height]; };
      const first = rect();
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
      const next = rect(), panel = document.querySelector('#conversation-view')!.getBoundingClientRect();
      const target = document.elementFromPoint(next[0] + next[2] / 2, next[1] + next[3] / 2);
      return first.every((value, index) => value === next[index]) && next[0] >= panel.left && next[0] + next[2] <= panel.right && !!target && button.contains(target);
    })).toBe(true);
    await fork.click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect.poll(() => wire.requests.filter(request => request.method === 'thread/fork').length).toBe(1);
    // The Fork runs on the click; the attached Fork replaces the selected Session.
    await expect.poll(() => selectedSessionId(page)).not.toBe(originalId);
    await expect(message).toHaveValue('');
    const forkId = await selectedSessionId(page);
    const forkConversation = (await snapshot()).conversation_id;
    await expect(transcript.getByText('Original native answer', { exact: true })).toBeVisible();
    await expect(page.getByText(/Native restored upload batch/)).toHaveCount(0);
    await expect(page.getByLabel('Completed Turn', { exact: true })).toHaveCount(1);
    await expect(usageButton).toHaveCount(1);
    expect(await usageDetails()).toBe(originalUsage);
    // As a Harness fork folds its copied prefix, the composer's session totals
    // include the inherited turn rather than starting empty.
    await expect(page.getByLabel('Session statistics', { exact: true }).getByRole('button', { name: '120 token', exact: true })).toBeVisible();
    // Native #319 copies uploads in the inherited post-response prefix before publishing the child.
    const root = join(fixture.workspaceA, '.agents/uploads', forkId);
    const batches = readdirSync(root);
    expect(batches).toHaveLength(1);
    expect(readFileSync(join(root, batches[0], 'note.txt'), 'utf8')).toBe('Owned by native Session');
    await connectionAction(page, 'Reconnect');
    await expect(page.getByLabel('Access token')).toBeHidden();
    await expect(message).toBeEnabled();
    // Model selection belongs to Session identity and is inherited by its Fork;
    // cold lineage replacement does not select the global default again.
    await expect.poll(async () => (await snapshot()).model?.configured.model).toBe('fixture/second-model');
    expect((await snapshot()).effective_approval_mode).toBeTruthy();
    // A reopened inherited Assistant remains a valid native continuation anchor.
    await expect(page.getByLabel('Completed Turn', { exact: true })).toHaveCount(1);
    await expect(usageButton).toHaveCount(1);
    expect(await usageDetails()).toBe(originalUsage);
    await page.getByRole('button', { name: 'Regenerate', exact: true }).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    expect(await fixture.gate('inherited-retry-reached')).toMatchObject({ kind: 'gate_reached', requestIndex: 2 });
    await fixture.release('inherited-retry-reached');
    await expect(transcript.getByText('Inherited replay answer', { exact: true })).toBeVisible();
    await settled();
    await expect(transcript.getByText('Regenerate my uploaded note', { exact: true })).toHaveCount(1);
    await expect(transcript.getByText('Original native answer', { exact: true })).toHaveCount(0);
    wire.holdNext('session/history', 'thread/resume');
    await sessionTree(page);
    await page.getByRole('dialog', { name: 'Session tree', exact: true }).getByRole('option').filter({ hasText: forkConversation }).click();
    await expect.poll(() => wire.held()).toBe(2);
    // Cold history is best-effort and may return stale_runtime as attach wins.
    // Establish live controls first, then deliver the actual late history reply.
    wire.releaseHeld('thread/resume');
    await expect(page.getByRole('button', { name: 'Regenerate', exact: true })).toBeEnabled();
    expect((await snapshot()).conversation_id).toBe(forkConversation);
    await expect(transcript.getByText('Original native answer', { exact: true })).toBeVisible();
    await expect(transcript.getByText('Inherited replay answer', { exact: true })).toHaveCount(0);
    wire.releaseHeld('session/history');
    expect(wire.held()).toBe(0);
    await page.setViewportSize({ width: 390, height: 844 });
    await usageButton.click();
    const mobileUsage = page.getByRole('dialog', { name: 'Turn usage', exact: true });
    await expect(mobileUsage).toBeVisible();
    expect(await mobileUsage.locator('[data-turn-usage-details]').innerText()).toBe(originalUsage);
    await page.screenshot({ path: 'test-results/turn-usage-mobile.png' });
    await page.keyboard.press('Escape');
    await message.fill('/model'); popup = page.locator('[data-model-picker]'); await expect(popup.getByRole('option', { name: /fixture\/second-model/ })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: 'test-results/commands-selector-mobile.png' });
    expect(errors).toEqual([]); passed = true;
  } catch (error) {
    // Capture before shutdown: teardown closes the socket and can otherwise
    // obscure the original failure. Read the current DOM without locator waits.
    try {
      const browser = page.isClosed() ? { closed: true } : await page.evaluate(() => ({
        notices: Array.from(document.querySelectorAll('.notice'), node => node.textContent),
      }));
      await test.info().attach('retry-native-frontier', {
        contentType: 'application/json',
        body: JSON.stringify({ phase, diagnostics: fixture.diagnostics(), requests: wire.requests, responses: wire.responses, browser }, null, 2),
      });
    } catch {
      // Failure diagnostics must never replace the original test exception.
    }
    throw error;
  } finally {
    // Close the browser connection before shutting down its Host so reconnect
    // cannot race Playwright context teardown.
    await page.close();
    const report = await fixture.stop(passed);
    await test.info().attach('retry-native-fixture-report', { contentType: 'application/json',
      body: JSON.stringify({ phase, report, diagnostics: fixture.diagnostics() }, null, 2) });
  }
});
