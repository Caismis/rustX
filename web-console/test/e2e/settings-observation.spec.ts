import { expect, test, type Page } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote, leaveRetainedDetail, openSettingsPage, settledSetting } from './shell-actions';
import { readSource } from './source-reading';

async function observationProbe(page: Page) {
  const requests: string[] = [];
  const notifications: string[] = [];
  const heldReads: { payload: any; release: () => void }[] = [];
  const heldWrites: { payload: any; release: () => void }[] = [];
  let holdReads = false;
  let holdWrites = false;
  await page.routeWebSocket(/ws:\/\//, socket => {
    const server = socket.connectToServer();
    const methods = new Map<string | number, string>();
    socket.onMessage(message => {
      const parsed = JSON.parse(String(message));
      if (parsed.method && parsed.id !== undefined) {
        methods.set(parsed.id, parsed.method);
        requests.push(parsed.method);
      }
      server.send(message);
    });
    server.onMessage(message => {
      const parsed = JSON.parse(String(message));
      if (parsed.method) {
        notifications.push(parsed.method);
        socket.send(message);
        return;
      }
      const method = methods.get(parsed.id);
      if (method) methods.delete(parsed.id);
      if (method === 'configuration/sourcesRead' && holdReads && parsed.result) {
        heldReads.push({ payload: parsed.result, release: () => socket.send(message) });
        return;
      }
      if (method === 'configuration/sourceWrite' && holdWrites && parsed.result) {
        heldWrites.push({ payload: parsed.result, release: () => socket.send(message) });
        return;
      }
      socket.send(message);
    });
  });
  return {
    requests, notifications, heldReads, heldWrites,
    armReads: () => { holdReads = true; },
    releaseReads: () => { holdReads = false; for (const read of heldReads.splice(0)) read.release(); },
    armWrites: () => { holdWrites = true; },
    releaseWrites: () => { holdWrites = false; for (const write of heldWrites.splice(0)) write.release(); },
    readsIssued: () => requests.filter(method => method === 'configuration/sourcesRead').length,
    writes: () => requests.filter(method => method === 'configuration/sourceWrite').length,
    changed: () => notifications.filter(method => method === 'configuration/changed').length,
  };
}

test('publications and an acknowledgement during outstanding convergence reads converge without replay', async ({ page }) => {
  const f = await startDogfood();
  const probe = await observationProbe(page);
  try {
    await routeWorkspaceHost(page, f); await page.goto('/'); await connectRemote(page, f.endpoint, f.token);
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('region', { name: 'Settings', exact: true });
    await openSettingsPage(page, 'Advanced');
    const backToAdvanced = settings.getByRole('button', { name: 'Back to Advanced', exact: true });
    await leaveRetainedDetail(backToAdvanced, settings.getByLabel('Response start timeout (seconds)', { exact: true }));
    await expect(settings.locator('[data-lifecycle=ready]')).toBeVisible();
    const field = settings.getByLabel('Response start timeout (seconds)', { exact: true });
    const unit = settings.getByRole('form', { name: 'Model timeout', exact: true });
    const save = settings.locator('[data-settings-footer]').getByRole('button', { name: 'Save', exact: true });
    const settle = async () => {
      for (let attempt = 0; attempt < 12 && (await unit.getAttribute('data-draft')); attempt++) {
        await expect.poll(() => probe.heldReads.length).toBeGreaterThan(0);
        probe.heldReads.shift()!.release();
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve(undefined))));
      }
      await settledSetting(unit);
    };

    await expect(field).toBeEnabled();
    probe.armReads();
    await field.fill('0.019');
    await save.click();
    await expect.poll(() => probe.readsIssued()).toBeGreaterThan(1);
    await settle();
    expect(probe.writes()).toBe(1);

    const changedBefore = probe.changed();
    probe.releaseReads();
    await expect(field).toBeEnabled();
    await field.fill('20');
    await save.click();
    await expect.poll(() => probe.changed()).toBeGreaterThan(changedBefore);
    await settle();
    probe.releaseReads();
    await expect(field).toHaveValue('20');
    expect(probe.writes()).toBe(2);
    const settledReads = probe.readsIssued();
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve(undefined))));
    expect(probe.readsIssued()).toBe(settledReads);
    expect(probe.heldReads).toHaveLength(0);
  } finally { await f.stop(false); }
});

test('a delayed write acknowledgement cannot regress a newer authoritative source observation', async ({ page }) => {
  const f = await startDogfood();
  const probe = await observationProbe(page);
  const remote = await AppServerHost.connectRemote({ endpoint: f.endpoint, token: f.token });
  try {
    await routeWorkspaceHost(page, f); await page.goto('/'); await connectRemote(page, f.endpoint, f.token);
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('region', { name: 'Settings', exact: true });
    await openSettingsPage(page, 'Advanced');
    const backToAdvanced = settings.getByRole('button', { name: 'Back to Advanced', exact: true });
    await leaveRetainedDetail(backToAdvanced, settings.getByLabel('Response start timeout (seconds)', { exact: true }));
    await expect(settings.locator('[data-lifecycle=ready]')).toBeVisible();

    await expect(settings.getByLabel('Maximum concurrent subagents', { exact: true })).toBeEnabled();
    probe.armWrites();
    probe.armReads();
    await settings.getByLabel('Maximum concurrent subagents', { exact: true }).fill('19');
    await settings.locator('[data-settings-footer]').getByRole('button', { name: 'Save', exact: true }).click();
    await expect.poll(() => probe.heldWrites.length).toBe(1);
    await expect.poll(() => probe.heldReads.length).toBeGreaterThan(0);

    const authored = readFileSync(f.settings, 'utf8');
    expect(authored).toContain('stream_idle_timeout_seconds = 600');
    writeFileSync(f.settings, authored.replace('stream_idle_timeout_seconds = 600', 'stream_idle_timeout_seconds = 600.001'));
    const timeout = settings.getByLabel('Response idle timeout (seconds)', { exact: true });
    await remote.client.call('configuration/reconcile', { target: { kind: 'user' } }, 'configuration_receipt');
    const latest = await readSource(remote, { kind: 'user' });
    expect(latest.user.authored?.model_timeout_policy?.stream_idle_timeout_seconds).toBe('600.001');
    probe.releaseReads();
    await expect(timeout).toHaveValue('600.001');

    // The delayed acknowledgement settles only the save outcome. The visible
    // whole projection stays the authoritative one and nothing is replayed.
    probe.releaseWrites();
    await settledSetting(settings.getByRole('form', { name: 'Subagent limits', exact: true }));
    await expect(timeout).toHaveValue('600.001');
    expect(probe.writes()).toBe(1);
  } finally { await remote.shutdown(); await f.stop(false); }
});
