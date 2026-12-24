import { expect, test } from '@playwright/test';
import { startDogfood } from './dogfood-server';
import { connectRemote } from './shell-actions';
import { routeWorkspaceHost } from './workspace-host';

const origin = (fleet: string, creator: string) => ({
  id: `origin-${fleet}`, operation_id: 'op', fleet_id: fleet, fleet_name: fleet, creator_id: creator, creator_name: creator, creator_session: `session-${creator}`, created_at_ms: "1",
});

test('Retained resources stay reachable without a Fleet and reconcile a lost cleanup reply before an explicit retry', async ({ page }) => {
  const fixture = await startDogfood('web_fleet');
  let passed = false;
  try {
    let rows = [
      { kind: 'session', id: 'session-planner', name: 'Planner', workspace_id: null, origin: origin('Alpha', 'Root One'), current_fleet_id: null, blocked: null, revision: 'p1' },
      { kind: 'session', id: 'session-reviewer', name: 'Reviewer', workspace_id: null, origin: origin('Beta', 'Root Two'), current_fleet_id: null, blocked: null, revision: 'r1' },
      { kind: 'session', id: 'session-resident', name: 'Resident', workspace_id: null, origin: null, current_fleet_id: null, blocked: 'Session is resident or busy', revision: null },
    ];
    const writes: unknown[] = [];
    let lose = true;
    await page.routeWebSocket(/ws:\/\//, socket => {
      const server = socket.connectToServer();
      socket.onMessage(message => {
        const request = JSON.parse(String(message));
        const reply = (result: unknown) => socket.send(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }));
        if (request.method === 'fleet/resources') reply({ type: 'fleet_resources', page: { items: rows, next: null } });
        else if (request.method === 'fleet/cleanupSession') {
          writes.push(request.params);
          if (lose) {
            lose = false;
            socket.send(JSON.stringify({ jsonrpc: '2.0', id: request.id, error: { code: -32000, message: 'Reply lost', data: { kind: 'outcome_unknown' } } }));
            return;
          }
          rows = rows.filter(row => row.id !== request.params.session_id);
          reply({ type: 'deletion', result: { status: 'deleted', session_id: request.params.session_id } });
        } else server.send(message);
      });
    });
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await page.getByRole('button', { name: 'Fleets', exact: true }).click();
    const fleets = page.getByRole('region', { name: 'Fleets', exact: true });
    await expect(fleets.getByText('No Fleets yet').first()).toBeVisible();
    await fleets.getByRole('button', { name: 'Retained resources', exact: true }).first().click();
    const list = fleets.getByRole('region', { name: 'Retained resources' }).getByRole('region', { name: /^Sessions/ });
    await expect(list.getByRole('listitem')).toHaveCount(3);
    await expect(list.getByText('Session is resident or busy')).toBeVisible();
    await expect(list.getByRole('checkbox', { name: 'Select Resident' })).toBeDisabled();

    await expect(list.getByText(/session-|Revision/)).toHaveCount(0);
    await fleets.getByRole('combobox', { name: 'Created by' }).click();
    await page.getByRole('option', { name: 'Root Two' }).click();
    await expect(list.getByRole('listitem')).toHaveCount(1);
    await fleets.getByRole('combobox', { name: 'Created by' }).click();
    await page.getByRole('option', { name: 'Any creator' }).click();

    for (const name of ['Planner', 'Reviewer']) {
      await list.getByRole('checkbox', { name: `Select ${name}` }).focus();
      await page.keyboard.press('Space');
    }
    await fleets.getByRole('button', { name: 'Review cleanup (2)' }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog.getByRole('listitem')).toHaveText(['Session · Planner', 'Session · Reviewer']);
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    expect(writes).toHaveLength(0);
    await fleets.getByRole('button', { name: 'Review cleanup (2)' }).click();
    await dialog.getByRole('button', { name: 'Delete 2' }).click();

    const results = fleets.getByRole('list', { name: 'Cleanup results' });
    await expect(results.getByRole('listitem').filter({ hasText: 'Reviewer' })).toContainText('Deleted');
    await expect(results.getByRole('listitem').filter({ hasText: 'Planner' })).toContainText('Not deleted · can retry');
    expect(writes).toEqual([{ session_id: 'session-planner', expected_target_revision: 'p1' }, { session_id: 'session-reviewer', expected_target_revision: 'r1' }]);

    await page.setViewportSize({ width: 390, height: 844 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await fleets.getByRole('button', { name: 'Review retry (1)' }).click();
    await expect(dialog.getByRole('listitem')).toHaveText(['Session · Planner']);
    await dialog.getByRole('button', { name: 'Delete 1' }).click();
    await expect(results.getByRole('listitem').filter({ hasText: 'Planner' })).toContainText('Deleted');
    await expect(list.getByRole('listitem')).toHaveCount(1);
    expect(writes).toHaveLength(3);
    passed = true;
  } finally {
    await page.close();
    await fixture.stop(passed);
  }
});
