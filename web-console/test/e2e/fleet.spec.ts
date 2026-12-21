import { expect, test } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { connectRemote, openEmptySession, openExistingSession } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

test('stopped Fleet keeps both native sessions through directed edits, departure and disband', async ({ page }) => {
  const fixture = await startDogfood('web_fleet');
  let passed = false;
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const first = await openEmptySession(page, fixture, 'Workspace A');
    const second = await openEmptySession(page, fixture, 'Workspace A');
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
    const fleet = page.getByRole('region', { name: 'Fleets', exact: true });
    const button = (name: string) => fleet.getByRole('button', { name, exact: true });
    await fleet.getByLabel('Fleet name').fill('Review');
    await button('Create Fleet').click();
    await expect(fleet.getByText('Stopped', { exact: true })).toBeVisible();
    await fleet.getByLabel('Member limit').last().fill('2');
    await button('Save limit').click();
    await expect(fleet.getByText('0 / 2')).toBeVisible();
    const member = (id: string) => fleet.locator(`[data-member-session="${id}"]`);
    const dialog = page.getByRole('dialog');
    for (const id of [first, second]) {
      await button('Add session').click();
      await dialog.getByRole('listitem').filter({ hasText: id }).getByRole('button', { name: 'Add session' }).click();
      await expect(member(id)).toBeVisible();
    }
    await expect(button('Add session')).toBeDisabled();
    await member(first).getByText('Outgoing connections (0)').click();
    await button('Connect').click();
    await expect(member(first)).toContainText('Outgoing connections (1)');
    await expect(member(second)).toContainText('Outgoing connections (0)');
    await member(first).getByRole('button', { name: 'Remove member' }).click();
    await expect(dialog).toContainText(`${first} → ${second}`);
    await expect(dialog).toContainText('Newly disconnected');
    await dialog.getByRole('button', { name: 'Remove member', exact: true }).click();
    await expect(member(second)).toContainText('Disconnected');
    await expect(fleet.getByText('1 / 2')).toBeVisible();
    await button('Disband Fleet').click();
    await dialog.getByRole('button', { name: 'Disband Fleet', exact: true }).click();
    await expect(fleet.getByText('No matching fleets')).toBeVisible();
    await openExistingSession(page, first);
    await openExistingSession(page, second);
    passed = true;
  } finally {
    await page.close();
    await fixture.stop(passed);
  }
});
