import { expect, test } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { connectRemote, createBoundSession, openExistingSession } from './shell-actions';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';

for (const action of ['fork', 'switch', 'reconnect'] as const) {
  test(`late ${action} response respects the current editor`, async ({ page }) => {
    const fixture = await startDogfood('web_fork_feedback');
    let retired = false;
    const wire = await wireProbe(page, { retired: () => { retired = true; } });
    const message = page.getByRole('textbox', { name: 'Message', exact: true });
    const attach = (name: string) => page.getByLabel('Attach files').setInputFiles({ name, mimeType: 'text/plain', buffer: Buffer.from(name) });
    const remove = (name: string) => page.getByRole('button', { name: `Remove ${name}`, exact: true });
    let passed = false;
    try {
      const source = await createBoundSession(fixture);
      const other = await createBoundSession(fixture, 'Workspace B');
      await routeWorkspaceHost(page, fixture);
      await page.goto('/');
      await connectRemote(page, fixture.endpoint, fixture.token);
      await openExistingSession(page, source);
      await message.fill('Fork source');
      if (action !== 'fork') {
        await expect(page.getByLabel('Attach files')).toBeEnabled();
        await attach('old.txt');
        await expect(page.getByLabel('Draft attachments').locator('[data-attachment-state=ready]')).toHaveCount(1, { timeout: 20000 });
        retired = false;
        wire.holdNext('turn/start');
      }
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      if (action === 'fork') {
        await expect(page.getByRole('button', { name: 'Regenerate', exact: true })).toBeEnabled();
        retired = false;
        wire.holdNext('thread/fork');
        await page.getByRole('button', { name: 'Branch into a new Session', exact: true }).click();
        await expect.poll(wire.held).toBe(1);
        await openExistingSession(page, other);
        await message.fill('Stay here');
        const before = wire.requests.length;
        expect(retired).toBe(false);
        wire.releaseHeld();
        await expect.poll(() => wire.requests.slice(before).some(row => row.method === 'session/list')).toBe(true);
        const child = wire.responses.find(row => row.method === 'thread/fork')!.result.session.id;
        await expect(page.locator(`button[data-session-id="${child}"]`)).toBeVisible();
        await expect(page.locator(`button[data-session-id="${other}"]`)).toHaveAttribute('aria-current', 'page');
        await expect(message).toBeFocused();
        await expect(message).toHaveValue('Stay here');
        expect(wire.requests.filter(row => row.method === 'thread/fork')).toHaveLength(1);
      } else {
        await expect.poll(wire.held).toBe(1);
        await expect(page.getByText('Completed fork answer.', { exact: true })).toBeVisible();
        await expect(message).toHaveJSProperty('readOnly', true);
        await openExistingSession(page, other);
        await message.fill('Keep this selection');
        await expect(page.getByLabel('Attach files')).toBeEnabled();
        await attach('new.txt');
        await expect(page.getByLabel('Draft attachments').locator('[data-attachment-state=ready]')).toHaveCount(1);
        await message.focus();
        await message.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(5, 9, 'backward'));
        if (action === 'reconnect') wire.loseNext('turn/start');
        expect(retired).toBe(false);
        wire.releaseHeld();
        if (action === 'reconnect') {
          await expect.poll(wire.lost).toBe(1);
          await connectRemote(page, fixture.endpoint, fixture.token);
        } else {
          await openExistingSession(page, source);
          await expect(remove('old.txt')).toHaveCount(0);
          await expect(message).toHaveValue('');
          await openExistingSession(page, other);
        }
        await expect(page.locator(`button[data-session-id="${other}"]`)).toHaveAttribute('aria-current', 'page');
        await expect(remove('new.txt')).toBeVisible();
        await expect(message).toHaveValue('Keep this selection');
        expect(await message.evaluate((el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd, el.selectionDirection])).toEqual([5, 9, 'backward']);
      }
      expect(wire.requests.filter(row => row.method === 'turn/start')).toHaveLength(1);
      passed = true;
    } finally { await page.close(); await fixture.stop(passed); }
  });
}
