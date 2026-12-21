import { expect, test } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { connectRemote, openEmptySession, openExistingSession } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

test('Fleet Board keeps paged history across Stop, Start, Stop All and active disband', async ({ page }) => {
  const fixture = await startDogfood('web_model_probe');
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
    const dialog = page.getByRole('dialog');
    const tab = (name: string) => fleet.getByRole('tab', { name });
    const confirm = async (name: string) => {
      await button(name).click();
      await dialog.getByRole('button', { name, exact: true }).click();
    };
    await button('New Fleet').click();
    await dialog.getByLabel('Fleet name').fill('Coordination');
    await dialog.getByRole('button', { name: 'Create Fleet', exact: true }).click();
    await tab('Members').click();
    for (const id of [first, second]) {
      await button('Add session').click();
      await dialog.getByRole('listitem').filter({ hasText: id }).getByRole('button', { name: 'Add session' }).click();
    }
    await tab('Board').click();
    await expect(fleet.getByText('No posts yet')).toBeVisible();
    await button('Start').click();
    const message = fleet.getByLabel('Board message');
    const post = async (body: string) => {
      await message.fill(body);
      await button('Post as User').click();
      const row = fleet.getByRole('listitem').filter({ has: page.getByText(body, { exact: true }) });
      await expect(row).toBeVisible();
      return row;
    };
    await expect(await post('First public note')).toContainText('Board only');
    for (let index = 1; index <= 30; index++) await post(`Note ${index}`);
    const requests = async () => (await fixture.control('requests')).requests.length;
    expect(await requests()).toBe(0);
    await fleet.getByRole('radio', { name: 'Selected members' }).click();
    await fleet.getByRole('checkbox', { name: new RegExp(first) }).click();
    const selected = await post('Review the plan. Reply with OK.');
    await expect.poll(requests).toBe(1);
    const recipient = (row: typeof selected, id: string) => row.locator(`[data-member-session="${id}"]`);
    await expect(recipient(selected, first)).toHaveCount(1);
    await expect(recipient(selected, second)).toHaveCount(0);
    await fleet.getByRole('radio', { name: 'All members' }).click();
    const broadcast = await post('Team update. Reply with OK.');
    await expect.poll(requests).toBe(3);
    await expect(recipient(broadcast, first)).toHaveCount(1);
    await expect(recipient(broadcast, second)).toHaveCount(1);
    await button('Stop').click();
    await expect(dialog).toContainText('Current work and approvals continue');
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).last().click();
    await expect(message).toBeVisible();
    await confirm('Stop');
    await expect(fleet.getByText('Stopped', { exact: true })).toBeVisible();
    await expect(message).toHaveCount(0);
    await button('Older posts').click();
    await expect(fleet.getByText('First public note')).toBeVisible();
    await button('Latest posts').click();
    await expect(broadcast).toBeVisible();
    await button('Start').click();
    await expect(message).toBeVisible();
    await button('Stop All').click();
    await expect(dialog).toContainText(first);
    await expect(dialog).toContainText(second);
    await dialog.getByRole('button', { name: 'Stop All', exact: true }).click();
    await expect(fleet.getByText('Stop All results (2)')).toBeVisible();
    await expect(message).toHaveCount(0);
    await button('Start').click();
    await expect(message).toBeVisible();
    await button('Fleet actions').click();
    await page.getByRole('menuitem', { name: 'Disband Fleet' }).click();
    await expect(dialog).toContainText('Board and run history');
    expect(await requests()).toBe(3);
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
    const tab = (name: string) => fleet.getByRole('tab', { name });
    const dialog = page.getByRole('dialog');
    await button('New Fleet').click();
    await dialog.getByLabel('Fleet name').fill('Review');
    await dialog.getByRole('button', { name: 'Create Fleet', exact: true }).click();
    await expect(fleet.getByText('Stopped', { exact: true })).toBeVisible();
    await button('Fleet actions').click();
    await page.getByRole('menuitem', { name: 'Member limit' }).click();
    await dialog.getByLabel('Member limit').fill('2');
    await dialog.getByRole('button', { name: 'Save limit', exact: true }).click();
    await expect(fleet.getByText('0 / 2')).toBeVisible();
    const member = (id: string) => fleet.locator(`li[data-member-session="${id}"]`);
    await tab('Members').click();
    for (const id of [first, second]) {
      await button('Add session').click();
      await dialog.getByRole('listitem').filter({ hasText: id }).getByRole('button', { name: 'Add session' }).click();
      await expect(member(id)).toBeVisible();
    }
    await expect(button('Add session')).toBeDisabled();
    const visit = async (id: string, draft: string) => {
      await member(id).locator('[data-card-open]').click();
      const editor = page.getByRole('textbox', { name: 'Message', exact: true });
      await editor.fill(draft);
      await page.getByRole('button', { name: 'Session actions' }).click();
      await page.getByRole('menuitem', { name: 'Fleets' }).click();
    };
    await visit(first, 'Review draft');
    await visit(second, 'Independent draft');
    await member(first).getByRole('button', { name: 'AgentCard', exact: true }).click();
    await dialog.getByRole('button', { name: 'Open session', exact: true }).click();
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Review draft');
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
    await tab('Tasks').click();
    await button('New task').click();
    await dialog.getByLabel('Task title').fill('Review the plan');
    await dialog.getByRole('button', { name: 'Create task', exact: true }).click();
    await expect(dialog.getByRole('heading', { name: 'Review the plan', level: 4 })).toBeVisible();
    await dialog.getByRole('button', { name: 'Edit task', exact: true }).click();
    await expect(dialog.getByLabel('Task title')).toHaveValue('Review the plan');
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog.getByText('Revision 1', { exact: false })).toBeVisible();
    await dialog.getByRole('button', { name: 'Complete task', exact: true }).click();
    await expect(dialog.getByText('Assignee Unassigned')).toBeVisible();
    await expect(dialog.getByText('Completed', { exact: true })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(fleet.getByRole('row').filter({ hasText: 'Review the plan' })).toContainText('Completed');
    expect((await fixture.control('requests')).requests).toHaveLength(0);
    await tab('Connections').click();
    await button('Connect').click();
    await expect(fleet.getByText('Sends to (1)')).toBeVisible();
    await fleet.getByRole('region', { name: 'Member', exact: true }).getByRole('button').nth(1).click();
    await expect(fleet.getByText('Sends to (0)')).toBeVisible();
    await expect(fleet.getByText('Receives from (1)')).toBeVisible();
    await tab('Members').click();
    await member(first).getByRole('button', { name: 'Remove member' }).click();
    await expect(dialog).toContainText(`${first} → ${second}`);
    await expect(dialog).toContainText('Newly disconnected');
    await dialog.getByRole('button', { name: 'Remove member', exact: true }).click();
    await expect(member(second)).toContainText('Disconnected');
    await expect(fleet.getByText('1 / 2')).toBeVisible();
    await button('Fleet actions').click();
    await page.getByRole('menuitem', { name: 'Disband Fleet' }).click();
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
