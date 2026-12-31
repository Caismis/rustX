import { expect, test } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, createBoundSession, openExistingSession, openSettingsPage, returnHome, savePage } from './shell-actions';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';

function capturedSystemPrompt(request: { body?: { messages?: Array<{ role?: string; content?: unknown }> } }): string {
  const system = request.body?.messages?.find(message => message.role === 'system');
  if (!system) throw new Error('Captured provider request had no system message.');
  if (typeof system.content === 'string') return system.content;
  if (Array.isArray(system.content)) {
    return system.content
      .map(part => (part && typeof part === 'object' && 'text' in part && typeof part.text === 'string' ? part.text : ''))
      .join('');
  }
  throw new Error('Unsupported captured system message shape.');
}

test('Issue #668: Trajectory stays readable across concurrent streaming, multibyte results, restart, and fork', async ({ page }) => {
  const fixture = await startDogfood('web_trajectory_durable_reads');
  const wire = await wireProbe(page);
  const browserErrors: string[] = [];
  page.on('pageerror', error => browserErrors.push(error.message));
  let passed = false;
  try {
    const multibyteBody = `MULTIBYTE_HEAD_668_日本語🚀\n${'漢字テスト🎯0123456789abcdef\n'.repeat(2500)}MULTIBYTE_TAIL_668_完了🏁\n`;
    expect(Buffer.byteLength(multibyteBody, 'utf8')).toBeGreaterThan(65_536);
    writeFileSync(join(fixture.workspaceA, 'multibyte-668.txt'), multibyteBody, 'utf8');

    const sessionId = await createBoundSession(fixture);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);

    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('region', { name: 'Settings', exact: true });
    await openSettingsPage(page, 'Agent');
    await settings.getByRole('textbox', { name: 'Global instructions', exact: true }).fill('INITIAL_PROMPT_668_ALPHA');
    await savePage(settings);
    await returnHome(page);
    await openExistingSession(page, sessionId);

    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Inspect multibyte file');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('Multibyte read complete.', { exact: true })).toBeVisible();

    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    await openSettingsPage(page, 'Agent');
    await settings.getByRole('textbox', { name: 'Global instructions', exact: true }).fill('UPDATED_PROMPT_668_BETA');
    await savePage(settings);
    await returnHome(page);
    await openExistingSession(page, sessionId);

    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('Second turn streaming');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await fixture.gate('turn2-streaming');

    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    const ledger = page.getByRole('table', { name: 'Trace ledger', exact: true });
    const inspector = page.getByRole('complementary', { name: 'Event details', exact: true });

    const initialPromptRow = ledger.locator('[data-display-type="SystemPromptCell"]').first();
    await expect(initialPromptRow).toContainText('Initial System Prompt');
    await initialPromptRow.click();
    await expect(inspector.getByRole('tabpanel')).toContainText('INITIAL_PROMPT_668_ALPHA');
    await expect(inspector.getByRole('tabpanel')).not.toContainText('UPDATED_PROMPT_668_BETA');
    await expect(inspector.getByRole('alert')).toHaveCount(0);

    const capturedMidStream = (await fixture.control('requests')).requests;
    expect(capturedMidStream.length).toBeGreaterThanOrEqual(3);
    const turn1CapturedPrompt = capturedSystemPrompt(capturedMidStream[0]);
    expect(turn1CapturedPrompt).toContain('INITIAL_PROMPT_668_ALPHA');
    const displayedInitialPrompt = await inspector.getByRole('tabpanel').textContent();
    expect(displayedInitialPrompt).toContain('INITIAL_PROMPT_668_ALPHA');

    const saved = capturedMidStream[1].body.messages.find((row: { role: string }) => row.role === 'tool').content;
    expect(saved).toContain('MULTIBYTE_HEAD_668_日本語🚀');
    const inspectSavedResult = async () => {
      await ledger.locator('[data-kind="tool"]').filter({ hasText: 'multibyte-668.txt' }).click();
      await inspector.getByRole('tab', { name: 'Result', exact: true }).click();
      const result = inspector.getByRole('tabpanel');
      await expect(result).toContainText('MULTIBYTE_HEAD_668_日本語🚀');
      expect(await result.textContent()).toBe(saved);
      await expect(inspector.getByRole('alert')).toHaveCount(0);
    };
    await inspectSavedResult();

    await fixture.release('turn2-streaming');
    const updatedPromptRow = ledger.locator('[data-display-type="SystemPromptCell"]').filter({ hasText: 'System Prompt Updated' }).last();
    await expect(updatedPromptRow).toBeVisible();
    await updatedPromptRow.click();
    await inspector.getByRole('tab', { name: 'Diff', exact: true }).click();
    await expect(inspector.getByRole('tabpanel')).toContainText('-INITIAL_PROMPT_668_ALPHA');
    await expect(inspector.getByRole('tabpanel')).toContainText('+UPDATED_PROMPT_668_BETA');
    const turn2CapturedPrompt = capturedSystemPrompt(capturedMidStream[2]);
    expect(turn2CapturedPrompt).toContain('UPDATED_PROMPT_668_BETA');

    await inspector.getByRole('button', { name: 'Close details', exact: true }).click();
    const responsesBeforeRestart = wire.responses.length;
    writeFileSync(join(fixture.workspaceA, 'multibyte-668.txt'), 'replacement after the read');
    await fixture.restartApp();
    const reconnectButton = page.getByRole('button', { name: 'Reconnect now', exact: true });
    await reconnectButton.waitFor({ state: 'visible', timeout: 15_000 }).catch(() => {});
    if (await reconnectButton.isVisible().catch(() => false)) {
      await reconnectButton.click();
    }
    await expect.poll(() => wire.responses.slice(responsesBeforeRestart).some(row =>
      row.method === 'session/list' && row.result.sessions.some((session: { id: string }) => session.id === sessionId),
    ), { timeout: 30_000 }).toBe(true);
    if (!await ledger.isVisible().catch(() => false)) {
      await openExistingSession(page, sessionId);
      await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    }
    await expect(page.locator(`button[data-session-id="${sessionId}"]`)).toHaveAttribute('aria-current', 'page');
    await expect(ledger).toBeVisible();

    const detailCountAfterRestart = wire.requests.filter(request => request.method === 'session/traceHistoryDetail').length;
    await expect(initialPromptRow).toContainText('Initial System Prompt');
    await initialPromptRow.click();
    await expect(inspector.getByRole('tabpanel')).toContainText('INITIAL_PROMPT_668_ALPHA');
    await expect(inspector.getByRole('alert')).toHaveCount(0);
    expect(wire.requests.filter(request => request.method === 'session/traceHistoryDetail').length).toBeGreaterThan(detailCountAfterRestart);
    await inspectSavedResult();
    await inspector.getByRole('button', { name: 'Close details', exact: true }).click();

    await page.getByRole('tab', { name: 'Chat', exact: true }).click();
    const secondTurn = page.getByRole('article', { name: 'Your message' }).filter({ hasText: 'Second turn streaming' });
    await expect(secondTurn.getByRole('button', { name: 'Edit message' })).toBeEnabled({ timeout: 30_000 });
    await secondTurn.getByRole('button', { name: 'Edit message' }).click();
    await secondTurn.getByRole('textbox').fill('Forked second turn');
    await page.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(page.getByText('Forked reply settled.', { exact: true })).toBeVisible();

    await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
    await expect(ledger.locator('[data-display-type="SystemPromptCell"]').first()).toContainText('Initial System Prompt');
    await ledger.locator('[data-display-type="SystemPromptCell"]').first().click();
    await expect(inspector.getByRole('tabpanel')).toContainText('INITIAL_PROMPT_668_ALPHA');
    await expect(inspector.getByRole('alert')).toHaveCount(0);

    const forkedUpdatedPrompt = ledger.locator('[data-display-type="SystemPromptCell"]').filter({ hasText: 'System Prompt Updated' }).last();
    await forkedUpdatedPrompt.click();
    await expect(inspector.getByRole('tabpanel')).toContainText('UPDATED_PROMPT_668_BETA');
    await expect(inspector.getByRole('alert')).toHaveCount(0);
    await inspectSavedResult();

    expect(wire.requests.some(request => request.method === 'session/traceDetail')).toBe(false);
    expect(wire.requests.some(request => request.method === 'session/traceHistoryDetail')).toBe(true);
    await expect(page.locator('vite-error-overlay')).toHaveCount(0);
    expect(browserErrors).toEqual([]);
    passed = true;
  } finally {
    await stopDogfoodPage(page, fixture, passed);
  }
});
