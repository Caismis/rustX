import { expect, test } from '@playwright/test';
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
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
      await expect(fleet.locator(`li[data-member-session="${id}"]`)).toBeVisible({ timeout: 20_000 });
    }
    await tab('Board').click();
    await expect(fleet.getByText('No posts yet')).toBeVisible();
    await button('Start').click();
    const message = fleet.getByLabel('Board message');
    const post = async (body: string) => {
      await message.fill(body);
      await button('Post as User').click();
      const row = fleet.getByRole('listitem').filter({ has: page.getByText(body, { exact: true }) });
      await expect(row).toBeVisible({ timeout: 20_000 });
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
      await expect(member(id)).toBeVisible({ timeout: 20_000 });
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
    const nodes = fleet.locator('.react-flow__node');
    await expect(nodes).toHaveCount(2);
    await expect(nodes.first()).toBeInViewport();
    const before = (await nodes.first().boundingBox())!;
    await page.mouse.move(before.x + 24, before.y + 24);
    await page.mouse.down();
    await page.mouse.move(before.x + 24, before.y + 110, { steps: 8 });
    await page.mouse.up();
    await expect.poll(async () => (await nodes.first().boundingBox())!.y).toBeGreaterThan(before.y + 40);
    await expect(dialog).toHaveCount(0);
    await button('Zoom to fit').click();
    await nodes.first().click();
    await expect(dialog.getByText('Sends to (0)')).toBeVisible();
    await dialog.getByRole('button', { name: 'Connect', exact: true }).click();
    await expect(dialog.getByText('Sends to (1)')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(fleet.locator('.react-flow__edge-path')).toHaveCount(1);
    await nodes.nth(1).click();
    await expect(dialog.getByText('Sends to (0)')).toBeVisible();
    await expect(dialog.getByText('Receives from (1)')).toBeVisible();
    await page.keyboard.press('Escape');
    await nodes.first().dblclick();
    await expect(page.getByRole('textbox', { name: 'Message', exact: true })).toHaveValue('Review draft');
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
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

test('model creates a stopped Fleet and stops the user-started Run only after reviewed approval', async ({ page }) => {
  const fixture = await startDogfood('web_fleet_management');
  let passed = false;
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const session = await openEmptySession(page, fixture, 'Workspace A');
    const send = async (text: string) => {
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill(text);
      await page.getByRole('button', { name: 'Send', exact: true }).click();
    };
    await send('Create the Launch Fleet');
    await expect(page.getByText('Launch is ready. Start it in Fleets.')).toBeVisible();
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
    const fleet = page.getByRole('region', { name: 'Fleets', exact: true });
    const team = (state: string) => fleet.getByRole('button', { name: `Launch · ${state}`, exact: true });
    await team('Stopped').click();
    await expect(fleet.getByText('1 / 2')).toBeVisible();
    await expect(fleet.getByRole('list', { name: 'Members of Launch' })).toHaveCount(1);
    const revision = () => {
      const database = new DatabaseSync(findFile(fixture.directory, 'fleet.sqlite3'), { readOnly: true, timeout: 5000 });
      try { return (database.prepare('SELECT CAST(revision AS TEXT) AS revision FROM fleets').all() as { revision: string }[]).map(row => row.revision); }
      finally { database.close(); }
    };
    expect(revision()).toEqual(['2']);
    await fleet.getByRole('button', { name: 'Start', exact: true }).click();
    await expect(team('Running')).toBeVisible();
    expect(revision()).toEqual(['3']);
    await openExistingSession(page, session);
    await send('Stop the Launch Fleet');
    const preview = page.getByRole('group', { name: 'Fleet change', exact: true });
    await expect(preview).toContainText('Action · Stop Fleet run');
    await expect(preview).toContainText('Fleet · Launch');
    await expect(preview).toContainText('Expected revision · 3');
    await expect(preview).toContainText('Operation ID · stop-launch');
    await expect(preview).toContainText('No connections change');
    await expect(preview).toContainText('Connected groups · 1 → 1');
    expect(revision()).toEqual(['3']);
    await page.getByRole('button', { name: 'Allow once', exact: true }).click();
    await expect(page.getByText('Launch is stopped.')).toBeVisible();
    expect(revision()).toEqual(['4']);
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
    await expect(team('Stopped')).toBeVisible();
    await expect(fleet.getByRole('button', { name: 'Start', exact: true })).toBeEnabled();
    expect((await fixture.control('requests')).requests).toHaveLength(4);
    passed = true;
  } finally {
    await page.close();
    await fixture.stop(passed);
  }
});

test('review and retry recruitment, delegate through a recruit and clean up after restart', async ({ page }) => {
  test.setTimeout(120_000);
  const fixture = await startDogfood('web_fleet_spawn');
  let passed = false;
  try {
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const session = await openEmptySession(page, fixture, 'Workspace A');
    const send = async (text: string) => {
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill(text);
      await page.getByRole('button', { name: 'Send', exact: true }).click();
    };
    await send('Create Launch');
    await expect(page.getByText('Launch is ready.')).toBeVisible();
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
    const fleet = page.getByRole('region', { name: 'Fleets', exact: true });
    await fleet.getByRole('button', { name: 'Launch · Stopped', exact: true }).click();
    await fleet.getByRole('button', { name: 'Start', exact: true }).click();
    await expect(fleet.getByRole('button', { name: 'Launch · Running', exact: true })).toBeVisible();
    await openExistingSession(page, session);
    await send('Recruit a reviewer');
    const preview = page.getByRole('group', { name: 'Fleet spawn', exact: true });
    await expect(preview).toContainText('New member mode · full_access');
    await expect(preview).toContainText('Check the manifest');
    const counts = () => {
      const db = new DatabaseSync(findFile(fixture.directory, 'fleet.sqlite3'), { readOnly: true, timeout: 5000 });
      try {
        const row = db.prepare(`SELECT (SELECT count(*) FROM memberships) AS members, (SELECT count(*) FROM edges) AS edges, (SELECT count(*) FROM spawns) AS spawns, (SELECT count(*) FROM board) AS posts`).get()!;
        return [row.members, row.edges, row.spawns, row.posts];
      } finally { db.close(); }
    };
    expect(counts()).toEqual([1, 0, 0, 0]);
    await page.getByRole('button', { name: 'Deny', exact: true }).click();
    await expect(page.getByText('Recruitment cancelled.')).toBeVisible({ timeout: 20_000 });
    expect(counts()).toEqual([1, 0, 0, 0]);
    await send('Try recruitment again');
    await page.getByRole('button', { name: 'Allow once', exact: true }).click();
    await expect(page.getByText('Acknowledged.')).toBeVisible({ timeout: 20_000 });
    await expect.poll(counts).toEqual([2, 2, 1, 1]);
    await expect.poll(async () => (await fixture.control("requests")).requests.length, { timeout: 20_000 }).toBe(7);
    const teams = () => page.getByRole('button', { name: 'Fleets', exact: true }).click();
    const button = (name: string) => fleet.getByRole('button', { name, exact: true });
    const dialog = page.getByRole('dialog');
    const reviewer = fleet.locator('li[data-member-session]').filter({has:page.getByRole('button', {name:'Reviewer',exact:true})});
    await teams();
    await fleet.getByRole('tab', {name:'Members'}).click();
    await reviewer.locator('[data-card-open]').click();
    await expect(page.getByText('Acknowledged.')).toBeVisible({ timeout: 20_000 });
    await send('Recruit a writer');
    await expect(page.getByText('Ready.', {exact:true})).toBeVisible({ timeout: 20_000 });
    await expect.poll(counts).toEqual([3, 4, 2, 2]);
    await expect.poll(async () => (await fixture.control("requests")).requests.length, { timeout: 20_000 }).toBe(10);
    await teams();
    await fleet.getByRole('tab', {name:'Tasks'}).click();
    await button('New task').click();
    await dialog.getByLabel('Task title').fill('Publish notes');
    await dialog.getByRole('button', {name:'Create task'}).click();
    await expect(dialog.getByRole('heading', {name:'Publish notes',level:4})).toBeVisible();
    await page.keyboard.press('Escape');
    await fleet.getByRole('tab', {name:'Members'}).click();
    await reviewer.getByRole('button', {name:'Remove member'}).click();
    await dialog.getByRole('button', {name:'Remove member',exact:true}).click();
    await expect(fleet.getByText('2 / 3')).toBeVisible();
    await expect(fleet.getByRole('tabpanel', {name:'Members'}).getByRole('button', {name:'Writer',exact:true})).toBeVisible();
    await button('Fleet actions').click();
    await page.getByRole('menuitem', {name:'Disband Fleet'}).click();
    await dialog.getByRole('button', {name:'Disband Fleet',exact:true}).click();
    await expect(fleet.getByText('No matching fleets')).toBeVisible();
    await openExistingSession(page, session);
    await expect(page.getByText('Recruitment cancelled.')).toBeVisible();
    await page.goto('about:blank');
    await fixture.restartApp();
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await teams();
    await button('Retained resources').click();
    const rows = fleet.getByRole('list', {name:'Retained resources'});
    await expect(rows.getByText('Created by Reviewer in Launch')).toBeVisible();
    const creator = rows.getByRole('checkbox', {name:'Select Reviewer',exact:true});
    await expect(creator).toBeEnabled();
    await creator.click();
    await button('Review cleanup (1)').click();
    await dialog.getByRole('button', {name:'Delete 1',exact:true}).click();
    await expect(fleet.getByRole('list', {name:'Cleanup results'})).toContainText('Deleted');
    await expect(rows.getByText('Created by Reviewer in Launch')).toBeVisible();
    await expect(rows.getByText('Reviewer', {exact:true})).toHaveCount(0);
    await openExistingSession(page, session);
    passed = true;
  } finally {
    await page.close();
    await fixture.stop(passed);
  }
});

function findFile(directory: string, name: string): string {
  for (const entry of readdirSync(directory, { recursive: true, withFileTypes: true }))
    if (entry.isFile() && entry.name === name) return join(entry.parentPath, entry.name);
  throw new Error(`${name} is missing under ${directory}`);
}
