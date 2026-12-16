import { choose } from './shell-actions';
import { readSource } from './source-reading';
import { openEmptySession, savePage } from './shell-actions';
import { expect, test } from '@playwright/test';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { startDogfood, stopDogfoodPage } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { connectRemote, connectionAction, enableWorkspaceCustomization, returnHome, openSettingsPage, openWorkspaceSettings } from './shell-actions';
import { wireProbe } from './wire-probe';

test('C01 C02 C06 C08 C09 C10 real zero-Session Settings, Workspace authorization and lost-write recovery', async ({ page }) => {
 const f = await startDogfood();
 const remote = await AppServerHost.connectRemote({ endpoint: f.endpoint, token: f.token });
 const wire = await wireProbe(page);
 try {
   await routeWorkspaceHost(page, f); await page.goto('/'); await connectRemote(page, f.endpoint, f.token);
   const catalog = await f.workspaceHost.host.listWorkspaces();
   const [a, b] = catalog.workspaces;
   const sessions = () => remote.client.call('session/list', { offset: 0, limit: 32 }, 'sessions');
   expect((await sessions()).sessions).toEqual([]);
   await page.getByRole('button', { name: 'Settings', exact: true }).click();
   const settings = page.getByRole('region', { name: 'Settings', exact: true });
   // Dirty staged drafts intercept the Home navigation with the unsaved-changes
   // modal, so the gesture and the discard run as one step.
   const discardLeave = async () => {
     await page.getByRole('button', { name: 'Home', exact: true }).click();
     const leave = page.getByRole('button', { name: 'Discard and leave', exact: true });
     if (await leave.isVisible()) await leave.click();
     await expect(page.getByRole('button', { name: 'Home', exact: true })).toHaveAttribute('aria-current', 'page');
   };
   await openSettingsPage(page, 'Advanced');
   await expect(settings.locator('[data-lifecycle=ready]')).toBeVisible();
   await settings.getByLabel('Response start timeout (seconds)', { exact: true }).fill('0.019');
   await savePage(settings);
   const source = await readSource(remote,{kind:'user'});
   expect(source.user.authored?.model_timeout_policy?.response_start_timeout_seconds).toBe('0.019');
   expect(source.workspace).toBeNull();
   await returnHome(page);
   await openWorkspaceSettings(page, a.displayName);
   await openSettingsPage(page, 'Tools & Permissions');
   await expect(settings.getByRole('switch', { name: 'Follow global settings', exact: true })).toBeChecked();
   await enableWorkspaceCustomization(page);
   // The User source authors every Native Tool, so this Workspace displays the
   // native effective value while authoring none of it.
   await expect(settings.getByRole('combobox', { name: 'Exposure for read', exact: true })).toHaveAttribute('data-value', 'direct');
   const builtinTools = () => settings.getByRole('form', { name: 'Built-in tools', exact: true });
   await expect(builtinTools()).toHaveAttribute('data-authored', 'absent');
   await expect(builtinTools()).not.toHaveAttribute('data-draft', /./);
   // An explicit edit against that displayed value saves as Workspace A's own
   // write — no staged draft to discard.
   await choose(settings, 'Exposure for read', 'Disabled');
   await savePage(settings);
   await openWorkspaceSettings(page, b.displayName);
   await openSettingsPage(page, 'Tools & Permissions');
   // Workspace B is a different target: Follow global settings starts checked
   // and Workspace A's write never reaches it.
   await expect(settings.getByRole('switch', { name: 'Follow global settings', exact: true })).toBeChecked();
   await enableWorkspaceCustomization(page);
   await expect(settings.getByRole('combobox', { name: 'Exposure for read', exact: true })).toHaveAttribute('data-value', 'direct');
   await expect(settings.getByRole('combobox', { name: 'Exposure for write', exact: true })).toHaveAttribute('data-value', 'direct');
   await expect(builtinTools()).not.toHaveAttribute('data-draft', /./);
   await openWorkspaceSettings(page, a.displayName);
   await openSettingsPage(page, 'Tools & Permissions');
   await enableWorkspaceCustomization(page);
   await expect(settings.getByRole('combobox', { name: 'Exposure for read', exact: true })).toHaveAttribute('data-value', 'disabled');
   await expect(settings.getByRole('combobox', { name: 'Exposure for write', exact: true })).toHaveAttribute('data-value', 'direct');
   const authored = await f.workspaceHost.host.configureWorkspace(a.id, f.endpoint, { kind: 'read' });
   if (authored.kind !== 'read') throw new Error('expected a read outcome');
   expect(authored.projection.workspace?.authored?.agent?.tools?.native).toHaveProperty('read', 'disabled');
   expect(authored.projection.workspace?.authored?.agent?.tools?.native).not.toHaveProperty('write');
   expect((await sessions()).sessions).toEqual([]);
   expect(wire.requests.some(row => ['thread/start', 'thread/resume', 'inbound/queue'].includes(row.method))).toBe(false);
   await expect(f.workspaceHost.host.configureWorkspace('unregistered', f.endpoint, { kind: 'read' })).rejects.toThrow('Unknown');
   await f.workspaceHost.host.removeWorkspace(await f.workspaceHost.host.listWorkspaces(), a.id);
   // A revoked target fences the next authored change and retains the draft.
   await choose(settings, 'Exposure for read', 'Direct');
   await settings.locator('[data-settings-footer]').getByRole('button', { name: 'Save', exact: true }).click();
   await expect(page.locator('[data-toast][data-foreground]').filter({ hasText: 'Unknown Workspace registration' })).toBeVisible();
   await expect(settings.getByRole('combobox', { name: 'Exposure for read', exact: true })).toHaveAttribute('data-value', 'direct');
   await discardLeave();
   await page.getByRole('button', { name: 'Settings', exact: true }).click();
   await settings.getByRole('button', { name: 'User (global)', exact: true }).click();
   await openSettingsPage(page, 'Tools & Permissions');
   // A fresh User lifetime carries no draft.
   const userTools = settings.getByRole('form', { name: 'Built-in tools', exact: true });
   await expect(userTools).not.toHaveAttribute('data-draft', /./);
   const before = wire.requests.filter(row => row.method === 'configuration/sourceWrite').length;
   wire.loseNext('configuration/sourceWrite');
   // The saved write is lost on the wire; the unit keeps its draft so the
   // change stays recoverable.
   await choose(settings, 'Exposure for read', 'Disabled');
   await settings.locator('[data-settings-footer]').getByRole('button', { name: 'Save', exact: true }).click();
   await expect.poll(wire.lost).toBe(1);
   await connectionAction(page, 'Reconnect');
   expect(wire.lost()).toBe(1);
   expect(wire.requests.filter(row => row.method === 'configuration/sourceWrite')).toHaveLength(before + 1);
   expect((await sessions()).sessions).toEqual([]);
 } finally { await remote.shutdown(); const report = await stopDogfoodPage(page, f, false); expect(report.requestCount).toBe(0); }
});

test('C13 C15 real native automatic commit waits for Session work and preserves the settled history', async ({ page }) => {
 const f = await startDogfood(); const wire = await wireProbe(page);
 const remote = await AppServerHost.connectRemote({ endpoint: f.endpoint, token: f.token });
 try {
   await routeWorkspaceHost(page, f); await page.goto('/'); await connectRemote(page, f.endpoint, f.token);
   await openEmptySession(page, f, 'Workspace A');
   const message = page.getByRole('textbox', { name: 'Message', exact: true }); await expect(message).toBeEnabled();
   const id = (await remote.client.call('session/list', { offset: 0, limit: 32 }, 'sessions')).sessions[0].id;
   const selection = await remote.client.call('session/settings', { session_id: id }, 'settings');
   await message.fill('Long action in A'); await message.press('Enter'); await f.gate('finish-a');
   const source = await readSource(remote,{kind:'user'});
   await remote.client.call('configuration/sourceWrite', { target: { kind: 'user' }, expected_revision: source.global_guidance!.revision,
     mutation: { kind: 'global_guidance', document: 'New instructions apply at the next safe boundary.' } }, 'sources_written');
   const waiting = page.getByText('Configuration changes will apply automatically after the current work settles.');
   await expect(waiting).toBeVisible();
   await page.screenshot({ path: '/tmp/rustx-configuration-waiting.png' });
   // The settled historical Request is frozen across the automatic commit.
   await page.getByRole('tab', { name: 'Trajectory', exact: true }).click();
   const requestBoundary = page.locator('[data-request-owner]').first();
   const recordId = await requestBoundary.getAttribute('data-request-owner');
   await requestBoundary.click();
   const traceDomain = `trace.records.${recordId!.slice('trace:'.length)}.detail`;
   const traceResponses = () => wire.responses.filter(row => row.method === 'session/traceHistoryDetail' && row.result?.type === 'session_trace_history_detail' && row.result.page.domain === traceDomain);
   const readTrace = () => {
     const request = wire.requests.filter(row => row.method === 'session/traceHistoryDetail' && row.params.record_id === recordId).at(-1)!;
     return wire.traceDetail({ session_id: request.params.session_id, node_id: request.params.node_id }, traceResponses().at(-1)!.result.page);
   };
   await expect.poll(() => traceResponses().length).toBe(1);
   const oldTrace = await readTrace();
   expect(oldTrace?.id).toBe(recordId);
   await f.release('finish-a');
   // Success is silent: the line disappears once native commits.
   await expect(waiting).toHaveCount(0);
   await expect(page.getByLabel('Session configuration', { exact: true })).toHaveCount(0);
   expect(await remote.client.call('session/settings', { session_id: id }, 'settings')).toEqual(selection);
   expect(await readTrace()).toEqual(oldTrace);
   // An instruction change is Trace-only: Chat shows no row for it.
   await page.getByRole('tab', { name: 'Chat', exact: true }).click();
   await expect(page.locator('[data-configuration-change]')).toHaveCount(0);
   expect((await f.control('requests')).requests).toHaveLength(1);
 } finally { await remote.shutdown(); await stopDogfoodPage(page, f, false); }
});
