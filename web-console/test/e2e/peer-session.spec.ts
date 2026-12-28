import { expect, test } from '@playwright/test';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { connectRemote, createBoundSession, openExistingSession } from './shell-actions';
import { wireProbe } from './wire-probe';
import { routeWorkspaceHost } from './workspace-host';

test('a protected sender allows one explicit reply across workspaces without opening history', async ({ page }) => {
  const fixture = await startDogfood('web_composer_identity');
  const wire = await wireProbe(page);
  let remote: AppServerHost | undefined;
  let passed = false;
  try {
    const first = await createBoundSession(fixture);
    const second = await createBoundSession(fixture, 'Workspace B');
    remote = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    await remote.renameSession(first, 'Kernel review');
    await remote.renameSession(second, 'Web console');
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await openExistingSession(page, first);
    const actions = page.getByRole('button', { name: 'Session actions', exact: true });
    await actions.press('Enter');
    await page.getByRole('menuitem', { name: 'Session details' }).press('Enter');
    const toggle = page.getByRole('switch', { name: 'Replies only' });
    await expect(toggle).not.toBeChecked();
    await toggle.press('Space');
    await expect(toggle).toBeChecked();
    await expect(toggle).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(actions).toBeFocused();
    const address = async (session_id: string) => {
      const { status } = await remote!.client.call('peer/status', { session_id, addresses: [] }, 'peer_status');
      if (!status) throw Error('Expected an ordinary session');
      return status.address;
    };
    await remote.client.call('peer/reply', { session_id: first, address: await address(first), target_address: await address(second),
      message: 'Composer identity 0', request_id: crypto.randomUUID() }, 'peer_reply');
    await openExistingSession(page, second);
    await expect(page.getByText('Canonical composer reply 0', { exact: true })).toBeVisible();
    const inbound = page.locator('[data-inbound-source="session"]');
    await expect(inbound).toContainText('Kernel review');
    await expect(inbound).toContainText('Accepted');
    await inbound.getByRole('button').first().press('Enter');
    const reply = inbound.getByRole('button', { name: 'Reply', exact: true });
    await expect(reply).toBeVisible();
    await expect(inbound.getByRole('button', { name: 'Open source' })).toHaveCount(0);
    await reply.press('Enter');
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('textbox').fill('Composer identity 1');
    await dialog.getByRole('button', { name: 'Send reply' }).press('Enter');
    await expect(dialog).toHaveCount(0);
    await expect(reply).toHaveCount(0);
    await openExistingSession(page, first);
    await expect(page.getByText('Canonical composer reply 1', { exact: true })).toBeVisible();
    await inbound.getByRole('button').first().press('Enter');
    await inbound.getByRole('button', { name: 'Open source' }).press('Enter');
    await expect(page.getByText('Canonical composer reply 0', { exact: true })).toBeVisible();
    expect(wire.requests.filter(row => row.method === 'peer/reply')).toHaveLength(1);
    passed = true;
  } finally {
    await remote?.shutdown();
    await stopDogfoodPage(page, fixture, passed);
  }
});
