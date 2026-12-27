import { expect, test } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote } from './shell-actions';

test('Python tools check multiple files locally and protect unsaved changes', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await page.getByRole('navigation', { name: 'Primary navigation' }).getByRole('button', { name: 'Python tools' }).click();
    const surface = page.getByRole('region', { name: 'Python tools' });
    await surface.getByRole('button', { name: 'Choose Workspace' }).click();
    await page.getByRole('menuitem', { name: 'Workspace A' }).click();
    await surface.getByRole('button', { name: 'New Python tool' }).click();
    await page.getByLabel('Directory name').fill('trial');
    await page.getByRole('button', { name: 'Create', exact: true }).click();
    await expect(surface.getByText('No issues')).toBeVisible({ timeout: 15000 });
    await surface.getByRole('button', { name: 'New module' }).click();
    await page.getByLabel('File name').fill('helpers.py');
    await page.getByRole('button', { name: 'Create', exact: true }).click();
    await surface.getByRole('textbox', { name: 'helpers.py' }).fill('x = missing_name');
    await expect(surface.getByText(/F821/)).toBeVisible();
    await surface.getByRole('button', { name: 'server.py' }).click();
    await surface.getByText(/F821/).click();
    await expect(surface.getByRole('textbox', { name: 'helpers.py' })).toBeFocused();
    await surface.getByRole('tab', { name: 'Try' }).click();
    await expect(surface.getByRole('button', { name: 'Save and load' })).toBeDisabled();
    await page.setViewportSize({ width: 390, height: 820 });
    await expect(surface.getByRole('button', { name: 'Save', exact: true })).toBeVisible();
    expect(await surface.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    await surface.getByRole('button', { name: 'Python tools' }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
  } finally {
    await fixture.stop(false);
  }
});

test('Python catalog shows inherited tools but keeps workspace packages out of Global', async ({ page }) => {
  const fixture = await startDogfood();
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await page.getByRole('navigation', { name: 'Primary navigation' }).getByRole('button', { name: 'Python tools' }).click();
    const surface = page.getByRole('region', { name: 'Python tools' });
    await surface.getByRole('button', { name: 'Choose Workspace' }).click();
    await page.getByRole('menuitem', { name: 'Workspace A' }).click();
    const local = surface.getByRole('listitem', { name: 'local-example' });
    const shared = surface.getByRole('listitem', { name: 'shared-example' });
    for (const [tab, name] of [['Workspace', 'local-example'], ['Global', 'shared-example']]) {
      await surface.getByRole('tab', { name: tab, exact: true }).click();
      await surface.getByRole('button', { name: 'New Python tool' }).click();
      await page.getByLabel('Directory name').fill(name);
      await page.getByRole('button', { name: 'Create', exact: true }).click();
      await surface.getByRole('button', { name: 'Save', exact: true }).click();
      await expect(surface.getByText(tab, { exact: true })).toBeVisible();
      await expect(surface.getByRole('tabpanel', { name: 'Files' })).toContainText('Saved');
      await surface.getByRole('button', { name: 'Python tools', exact: true }).click();
      await expect(surface.getByRole('listitem', { name })).toBeVisible();
    }
    await expect(local).toHaveCount(0);
    await surface.getByRole('tab', { name: 'Workspace', exact: true }).click();
    await expect(local).toBeVisible();
    await expect(shared).toBeVisible();
    await surface.getByRole('button', { name: 'Manage environments' }).click();
    await expect(surface.getByText('local-example', { exact: true })).toBeVisible();
    await expect(surface.getByText('shared-example', { exact: true })).toBeVisible();
  } finally {
    await fixture.stop(false);
  }
});
