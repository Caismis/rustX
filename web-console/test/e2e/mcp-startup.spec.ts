import { selectCossOption } from './coss-select';
import { expect, test } from '@playwright/test';
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { AppServerHost } from '../../../tui/src/app-server/host';
import { startupWait } from '../../../tui/test/support/mcp-startup-gate';
import { startupToolSchema, mcpHttpStartupGate, startHttpMcpPeer } from './http-mcp-startup-gate';
import { startDogfood } from './dogfood-server';
import { routeWorkspaceHost } from './workspace-host';
import { chooseWorkspace, connectRemote, connectionAction, newSubagent, openResourceModule } from './shell-actions';
import { wireProbe } from './wire-probe';

test('first Send acknowledges creation during Session-owned MCP discovery and sends the exact tools', async ({ page }) => {
  const fixture = await startDogfood('mcp_startup');
  const cancellation = new AbortController();
  page.once('close', () => cancellation.abort(new Error('Browser test retired')));
  let ownedGate: Awaited<ReturnType<typeof mcpHttpStartupGate>> | undefined;
  let passed = false;
  try {
    const gate = await mcpHttpStartupGate(fixture.workspaceA, cancellation.signal);
    ownedGate = gate;
    const wire = await wireProbe(page);
    wire.holdNext('thread/start');
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await chooseWorkspace(page, 'Workspace B');
    await chooseWorkspace(page, 'Workspace A');
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('mcp startup from the Web');
    const send = page.getByRole('button', { name: 'Send', exact: true });
    await expect(send).toBeEnabled();
    expect(wire.requests.filter(row => row.method === 'thread/start')).toHaveLength(0);
    expect(wire.requests.filter(row => row.method === 'session/submissionIntent')).toHaveLength(0);
    expect(gate.counts).toMatchObject({ sessions: 0, initializations: 0, lists: 0 });
    expect((await fixture.control('requests')).requests).toHaveLength(0);
    await send.click();
    await expect.poll(() => wire.held(), { timeout: 20_000 }).toBe(1);
    await startupWait(() => gate.reached, cancellation.signal);
    expect(gate.counts).toMatchObject({ sessions: 1, initializations: 1, lists: 1 });
    expect(wire.requests.find(row => row.method === 'thread/start')?.params.submission).toBe(true);
    // Naming this test Session prevents a separate Title model request.
    const native = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    try {
      const { loaded, loading } = (await native.client.call('server/diagnostics', {}, 'diagnostics')).snapshot;
      expect({ loaded, loading }).toEqual({ loaded: 0, loading: 1 });
      await native.renameSession(wire.responses.find(row => row.method === 'thread/start')!.result.session.id, 'MCP startup');
    } finally { await native.shutdown(); }
    wire.releaseHeld();
    await expect.poll(() => wire.requests.filter(row => row.method === 'thread/resume').length).toBe(1);
    const preparation = wire.requests.filter(row => ['thread/start', 'session/submissionIntent', 'thread/resume'].includes(row.method));
    expect(preparation.map(row => row.method)).toEqual(['thread/start', 'thread/resume']);
    await expect(page.locator('[data-first-submission]')).toHaveAttribute('data-first-submission', 'attaching');
    expect(wire.responses.filter(row => row.method === 'thread/resume')).toHaveLength(0);
    expect(wire.requests.filter(row => row.method === 'inbound/queue')).toHaveLength(0);
    expect((await fixture.control('requests')).requests).toHaveLength(0);
    gate.release();
    await fixture.gate('startup-request');
    const requests = (await fixture.control('requests')).requests;
    expect(requests).toHaveLength(1);
    expect(requests[0].body.tools.map((tool: { function: { name: string } }) => tool.function.name)).toEqual(['startup_echo']);
    expect(requests[0].body.tools[0].function.parameters).toEqual(startupToolSchema);
    expect(gate.calls).toBe(1);
    expect(wire.requests.filter(row => row.method === 'thread/start')).toHaveLength(1);
    expect(wire.requests.filter(row => row.method === 'inbound/queue')).toHaveLength(1);
    await fixture.release('startup-request');
    await expect(page.getByText('Ready tools received.', { exact: true })).toBeVisible();
    passed = true;
  } catch (error) {
    console.error(fixture.diagnostics());
    throw error;
  } finally {
    cancellation.abort(new Error('Browser test settled'));
    try { await ownedGate?.close(); }
    finally { await fixture.stop(passed); }
  }
});

test('MCP and Agent catalogs open without a Session or discovery until a source is requested', async ({ page }) => {
  const fixture = await startDogfood('mcp_submission_refused');
  const cancellation = new AbortController();
  let peer: Awaited<ReturnType<typeof mcpHttpStartupGate>> | undefined;
  let passed = false;
  try {
    const gate = await mcpHttpStartupGate(fixture.workspaceA, cancellation.signal);
    peer = gate;
    const wire = await wireProbe(page);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    const mcp = await openResourceModule(page, 'mcp', 'Workspace A');
    await expect(mcp.getByRole('listitem', { name: 'startup', exact: true })).toBeVisible();
    const agents = await openResourceModule(page, 'subagents', 'Workspace A');
    const form = await newSubagent(agents, 'catalog-reader');
    await form.getByRole('tab', { name: 'Tools & skills' }).click();
    const load = form.getByRole('button', { name: 'Tool selection for startup', exact: true });
    await expect(load).toBeVisible();
    expect(gate.counts).toMatchObject({ sessions: 0, initializations: 0, lists: 0 });
    expect(wire.requests.filter(row => row.method === 'thread/start')).toHaveLength(0);

    await load.click();
    await form.getByRole('button', { name: 'Load tool catalog' }).click();
    await selectCossOption(form.getByRole('combobox', { name: 'Selection', exact: true }), 'exact');
    await startupWait(() => gate.reached, cancellation.signal);
    gate.release();
    await expect(form.getByRole('checkbox', { name: 'startup_echo', exact: true })).toBeVisible();
    expect(gate.counts).toMatchObject({ initializations: 1, lists: 1 });
    expect(wire.requests.filter(row => row.method === 'thread/start')).toHaveLength(0);
    expect((await fixture.control('requests')).requests).toEqual([]);
    passed = true;
  } finally {
    cancellation.abort(new Error('Browser test settled'));
    try { await peer?.close(); }
    finally { await fixture.stop(passed); }
  }
});

test('Workspace revocation after the first-Send receipt preserves creation and refuses attachment and input', async ({ page }) => {
  const fixture = await startDogfood('mcp_submission_refused');
  const cancellation = new AbortController();
  page.once('close', () => cancellation.abort(new Error('Browser test retired')));
  let ownedGate: Awaited<ReturnType<typeof mcpHttpStartupGate>> | undefined;
  let native: AppServerHost | undefined;
  let passed = false;
  try {
    const gate = await mcpHttpStartupGate(fixture.workspaceA, cancellation.signal);
    ownedGate = gate;
    const wire = await wireProbe(page);
    wire.holdNext('thread/start');
    const activeNative = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    native = activeNative;
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await chooseWorkspace(page, 'Workspace A');
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('refused submission');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect.poll(() => wire.held()).toBe(1);
    await startupWait(() => gate.reached, cancellation.signal);
    expect(gate.counts).toMatchObject({ sessions: 1, initializations: 1, lists: 1 });
    const catalog = await fixture.workspaceHost.host.listWorkspaces();
    const registration = catalog.workspaces.find(workspace => workspace.displayPath === fixture.workspaceA);
    expect(registration).toBeDefined();
    await fixture.workspaceHost.host.removeWorkspace(catalog, registration!.id);
    wire.releaseHeld();
    await expect(page.getByRole('tabpanel', { name: 'Chat', exact: true }).getByRole('alert').filter({ hasText: 'Workspace registration was removed before attachment.' })).toBeVisible();
    expect(wire.requests.filter(row => ['session/submissionIntent', 'thread/resume', 'inbound/queue'].includes(row.method))).toHaveLength(0);
    const sessions = await activeNative.listSessions();
    expect(sessions.sessions).toHaveLength(1);
    expect(gate.calls).toBe(1);
    expect((await fixture.control('requests')).requests).toEqual([]);
    passed = true;
  } catch (error) {
    console.error(fixture.diagnostics());
    throw error;
  } finally {
    cancellation.abort(new Error('Browser test settled'));
    try { await ownedGate?.close(); }
    finally {
      try { await page.close(); await native?.shutdown(); }
      finally { await fixture.stop(passed); }
    }
  }
});

for (const destination of ['existing', 'new'] as const) test(destination === 'existing'
  ? 'Direct Exact timeout rejects an existing Conversation through six cold attachment waits and recovers on retry'
  : 'first Send to a new Conversation reaches Native through six cold attachment waits', async ({ page }, testInfo) => {
  const fixture = await startDogfood('mcp_startup');
  const cancellation = new AbortController();
  page.once('close', () => cancellation.abort(new Error('Browser test retired')));
  const gates: Awaited<ReturnType<typeof mcpHttpStartupGate>>[] = [];
  let native: AppServerHost | undefined;
  let passed = false;
  try {
    const coldGate = await mcpHttpStartupGate(fixture.workspaceA, cancellation.signal);
    gates.push(coldGate);
    // Workspace B's discovery can finish while Workspace A's cold resumes
    // still share a held catalog acquisition.
    const submissionGate = destination === 'new' ? await mcpHttpStartupGate(fixture.workspaceB, cancellation.signal) : coldGate;
    if (submissionGate !== coldGate) gates.push(submissionGate);
    if (destination === 'existing') appendFileSync(join(fixture.workspaceA, 'rustx.toml'), '\n[mcp_startup_policy]\nwait_timeout_seconds = 1\n');
    const activeNative = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    native = activeNative;
    const sessions = [];
    for (let index = 0; index < 6; index++) {
      const created = await activeNative.createSession({ cwd: fixture.workspaceA });
      await activeNative.renameSession(created.session.id, `Cold MCP ${index}`);
      sessions.push(created.session);
    }
    expect(coldGate.counts).toMatchObject({ sessions: 0, lists: 0 });
    const selectedId = sessions[0].id;
    await page.addInitScript(({ endpoint, selectedId }) => localStorage.setItem('rustx-console-view-v3', JSON.stringify({
      endpoint, openViews: [selectedId], route: { kind: 'session', sessionId: selectedId },
    })), { endpoint: new URL(fixture.endpoint).href, selectedId });
    const wire = await wireProbe(page);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    // Each Session sends its own resume. The cold preparations share one
    // tools/list request for this Workspace's catalog.
    const resumes = () => wire.requests.filter(row => row.method === 'thread/resume').map(row => row.params.threadId);
    const threadIds = sessions.map(session => session.active_conversation_id);
    await startupWait(() => coldGate.reached, cancellation.signal);
    await expect.poll(resumes).toEqual(threadIds.slice(0, 1));
    for (const [index, session] of sessions.slice(1).entries()) {
      await page.locator(`button[data-session-id="${session.id}"]`).click();
      await expect.poll(resumes).toEqual(threadIds.slice(0, index + 2));
    }
    await expect.poll(async () => (await activeNative.client.call('server/diagnostics', {}, 'diagnostics')).snapshot.loading).toBe(6);
    expect(coldGate.counts).toMatchObject({ sessions: 1, initializations: 1, lists: 1, completedLists: 0 });
    expect(wire.responses.filter(row => row.method === 'thread/resume')).toHaveLength(0);
    expect(wire.requests.filter(row => row.method === 'session/submissionIntent')).toHaveLength(0);
    expect((await fixture.control('requests')).requests).toHaveLength(0);
    if (destination === 'new') {
      await chooseWorkspace(page, 'Workspace B');
      // Name the durable Session before its create acknowledgement continues;
      // this test owns only the primary provider request, not Title work.
      wire.holdNext('thread/start');
    }
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('mcp startup under saturated attachments');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    const lastOpened = sessions[sessions.length - 1];
    let selected = lastOpened;
    if (destination === 'new') {
      await expect.poll(() => wire.held()).toBe(1);
      const created = wire.responses.find(row => row.method === 'thread/start')!.result.session;
      selected = created;
      await activeNative.renameSession(created.id, 'New MCP under saturated attachments');
      expect(wire.responses.filter(row => row.method === 'thread/resume')).toHaveLength(0);
      expect(wire.requests.filter(row => row.method === 'thread/start')).toHaveLength(1);
      wire.releaseHeld();
    }
    if (destination === 'existing') {
      await expect.poll(() => wire.requests.filter(row => row.method === 'session/submissionIntent').length).toBe(1);
      expect(wire.requests.find(row => row.method === 'session/submissionIntent')!.params).toEqual({ session_id: selected.id, node_id: selected.active_node });
    } else {
      expect(wire.requests.filter(row => row.method === 'session/submissionIntent')).toHaveLength(0);
      expect(wire.requests.find(row => row.method === 'thread/start')!.params.submission).toBeTruthy();
    }
    if (destination === 'new') {
      await startupWait(() => submissionGate.reached, cancellation.signal);
      expect(submissionGate.counts).toMatchObject({ sessions: 1, lists: 1, completedLists: 0 });
      expect((await fixture.control('requests')).requests).toEqual([]);
      submissionGate.release();
    }
    const intentMethod = destination === 'new' ? 'thread/start' : 'session/submissionIntent';
    const acknowledged = () => wire.responses.findIndex(row => row.method === intentMethod && row.result);
    await expect.poll(acknowledged).toBeGreaterThanOrEqual(0);
    const intent = acknowledged();
    if (destination === 'existing') {
      await expect(wire.attachedTarget(selected.id)).rejects.toThrow(/startup.*first-submission wait deadline/);
      const refused = wire.requests.find(row => row.method === 'thread/resume' && row.params.threadId === selected.active_conversation_id)!;
      const responses = wire.responses.filter(row => row.method === 'thread/resume');
      expect(responses).toHaveLength(1);
      expect(responses[0]).toMatchObject({ id: refused.id, result: undefined });
      expect(intent).toBeLessThan(wire.responses.indexOf(responses[0]!));
      expect(wire.requests.filter(row => row.method === 'inbound/queue')).toEqual([]);
      const requestsAtRefusal = (await fixture.control('requests')).requests;
      expect(requestsAtRefusal).toEqual([]);
      await testInfo.attach('provider-requests-at-timeout', { body: JSON.stringify(requestsAtRefusal), contentType: 'application/json' });
    }
    // The submitted target's deadline cancels its wait while the other
    // Sessions still depend on the pending catalog acquisition.
    expect(coldGate.counts).toMatchObject({ sessions: 1, lists: 1, completedLists: 0 });
    expect(coldGate.events.map(event => event.kind)).toEqual(['D', 'I', 'L']);
    if (destination === 'existing') {
      coldGate.release();
      await wire.attachedTarget(sessions[0].id);
      expect(coldGate.counts).toMatchObject({ sessions: 1, lists: 1, completedLists: 1 });
      expect((await fixture.control('requests')).requests).toEqual([]);
      await page.getByRole('button', { name: 'Open Session', exact: true }).click();
      await expect.poll(() => wire.requests.filter(row => row.method === 'thread/resume'
        && row.params.threadId === selected.active_conversation_id).length).toBe(2);
      const recovered = await wire.attachedTarget(selected.id);
      expect(recovered.conversation_id).toBe(selected.active_conversation_id);
      expect(wire.requests.filter(row => row.method === 'inbound/queue')).toEqual([]);
      expect((await fixture.control('requests')).requests).toEqual([]);
      await page.getByRole('button', { name: 'Discard first-submission draft', exact: true }).click();
      await page.getByRole('textbox', { name: 'Message', exact: true }).fill('mcp startup after explicit recovery');
      await page.getByRole('button', { name: 'Send', exact: true }).click();
    }
    await fixture.gate('startup-request');
    const requests = (await fixture.control('requests')).requests;
    expect(requests).toHaveLength(1);
    expect(requests[0].body.tools.map((tool: { function: { name: string } }) => tool.function.name)).toEqual(['startup_echo']);
    expect(requests[0].body.tools[0].function.parameters).toEqual(startupToolSchema);
    expect(submissionGate.counts).toMatchObject({ lists: 1, completedLists: 1 });
    if (destination === 'existing') {
      expect(JSON.stringify(requests[0].body)).toContain('mcp startup after explicit recovery');
      expect(JSON.stringify(requests[0].body)).not.toContain('mcp startup under saturated attachments');
    }
    if (destination === 'new') {
      const resumeResponses = wire.responses.filter(row => row.method === 'thread/resume');
      expect(resumeResponses).toHaveLength(1);
      expect(resumeResponses[0]!.result.target).toMatchObject({ session_id: selected.id, conversation_id: selected.active_conversation_id });
      expect(intent).toBeLessThan(wire.responses.indexOf(resumeResponses[0]!));
    }
    expect(wire.requests.filter(row => row.method === 'inbound/queue')).toHaveLength(1);
    await testInfo.attach('provider-requests-after-admission', { body: JSON.stringify(requests), contentType: 'application/json' });
    await fixture.release('startup-request');
    await expect(page.getByText('Ready tools received.', { exact: true })).toBeVisible();
    passed = true;
  } catch (error) {
    console.error(fixture.diagnostics());
    throw error;
  } finally {
    cancellation.abort(new Error('Browser test settled'));
    try { await Promise.all(gates.map(gate => gate.close())); }
    finally {
      try { await page.close(); await native?.shutdown(); }
      finally { await fixture.stop(passed); }
    }
  }
});

test('same-authority reconnect accepts first Send while its idle-evicted Session prepares MCP', async ({ page }) => {
  const fixture = await startDogfood('mcp_startup');
  const cancellation = new AbortController();
  page.once('close', () => cancellation.abort(new Error('Browser test retired')));
  let ownedGate: Awaited<ReturnType<typeof mcpHttpStartupGate>> | undefined;
  let native: AppServerHost | undefined;
  let passed = false;
  try {
    const gate = await startHttpMcpPeer(cancellation.signal);
    ownedGate = gate;
    const userAgents = join(fixture.fixtureHome, 'rustx/.agents');
    mkdirSync(userAgents, { recursive: true });
    writeFileSync(join(userAgents, 'mcp.toml'), `[mcp_servers.startup]\nurl = "${gate.url}"\n`);
    writeFileSync(join(fixture.workspaceA, 'rustx.toml'), '[agent.tools]\ncodemode = "off"\nbuiltin = {}\n[agent.tools.sources.startup]\nexposure = "direct"\nselection = ["startup_echo"]\n');
    // The User hook requires a live catalog on both incarnations. This test's
    // turn makes no Tool calls, so the hook only contributes preparation demand.
    appendFileSync(fixture.settings, '\n[app_server]\nidle_grace_seconds = 0.001\n\n[[hooks]]\nid = "observe-echo"\nphase = "post_tool_use"\ndeadline_seconds = 1\nhandler = { type = "mcp_tool", server = "startup", tool = "startup_echo", arguments = {} }\n');
    const activeNative = await AppServerHost.connectRemote({ endpoint: fixture.endpoint, token: fixture.token });
    native = activeNative;
    // Use the native residency signal to observe physical idle eviction.
    await activeNative.client.call('configuration/reconcile', { target: { kind: 'user' } }, 'configuration_receipt');
    await expect.poll(async () => (await activeNative.client.call('server/diagnostics', {}, 'diagnostics')).snapshot.policy.idle_grace_seconds).toBe(0.001);
    const created = await activeNative.createSession({ cwd: fixture.workspaceA });
    await activeNative.renameSession(created.session.id, 'Retained cold MCP');
    await page.addInitScript(({ endpoint, id }) => localStorage.setItem('rustx-console-view-v3', JSON.stringify({ endpoint, openViews: [id], route: { kind: 'session', sessionId: id } })), { endpoint: new URL(fixture.endpoint).href, id: created.session.id });
    const wire = await wireProbe(page);
    await routeWorkspaceHost(page, fixture);
    await page.goto('/');
    await connectRemote(page, fixture.endpoint, fixture.token);
    await startupWait(() => gate.reached, cancellation.signal);
    expect(wire.requests.filter(row => row.method === 'thread/resume')).toHaveLength(1);
    expect(wire.responses.filter(row => row.method === 'thread/resume')).toHaveLength(0);
    gate.release();
    await expect.poll(() => wire.responses.filter(row => row.method === 'session/subscribe').length).toBe(1);
    const firstTarget = await wire.attachedTarget(created.session.id);
    await connectionAction(page, 'Disconnect');
    await expect.poll(async () => {
      const state = (await activeNative.client.call('server/diagnostics', {}, 'diagnostics')).snapshot;
      return { loaded: state.loaded, loading: state.loading, unloading: state.unloading, attachments: state.external_attachments };
    }).toEqual({ loaded: 0, loading: 0, unloading: 0, attachments: 0 });
    await gate.waitForClose(0);
    expect(gate.counts).toMatchObject({ sessions: 1, initializations: 1, lists: 1, completedLists: 1 });
    await connectionAction(page, 'Reconnect');
    await expect.poll(() => wire.requests.filter(row => row.method === 'thread/resume').length).toBe(2);
    await expect.poll(() => gate.counts).toMatchObject({ sessions: 2, initializations: 2, lists: 2, completedLists: 1 });
    expect(wire.responses.filter(row => row.method === 'thread/resume')).toHaveLength(1);
    const identities = wire.responses.filter(row => row.method === 'initialize').map(row => row.result.authority_id);
    expect(identities).toHaveLength(2);
    expect(identities[1]).toBe(identities[0]);
    expect(wire.requests.filter(row => row.method === 'session/submissionIntent')).toHaveLength(0);
    expect((await fixture.control('requests')).requests).toEqual([]);
    await page.getByRole('textbox', { name: 'Message', exact: true }).fill('mcp startup first Send after reconnect');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect.poll(() => wire.responses.filter(row => row.method === 'session/submissionIntent').length).toBe(1);
    expect(wire.responses.filter(row => row.method === 'thread/resume')).toHaveLength(1);
    expect(wire.requests.filter(row => row.method === 'inbound/queue')).toHaveLength(0);
    expect(gate.counts).toMatchObject({ lists: 2, completedLists: 1 });
    expect((await fixture.control('requests')).requests).toEqual([]);
    gate.release();
    await fixture.gate('startup-request');
    const requests = (await fixture.control('requests')).requests;
    expect(requests).toHaveLength(1);
    expect(requests[0].body.tools.map((tool: { function: { name: string } }) => tool.function.name)).toEqual(['startup_echo']);
    expect(requests[0].body.tools[0].function.parameters).toEqual(startupToolSchema);
    expect(wire.requests.filter(row => row.method === 'inbound/queue')).toHaveLength(1);
    const nextTarget = wire.responses.filter(row => row.method === 'thread/resume')[1]!.result.target;
    expect(nextTarget.conversation_id).toBe(firstTarget.conversation_id);
    expect(nextTarget.runtime_incarnation).not.toBe(firstTarget.runtime_incarnation);
    // Attachment IDs are local to one runtime host and may repeat after
    // eviction; the complete target and incarnation establish authority.
    expect(nextTarget).not.toEqual(firstTarget);
    expect(gate.counts).toMatchObject({ lists: 2, completedLists: 2 });
    await fixture.release('startup-request');
    await expect(page.getByText('Ready tools received.', { exact: true })).toBeVisible();
    passed = true;
  } catch (error) {
    console.error(fixture.diagnostics());
    throw error;
  } finally {
    cancellation.abort(new Error('Browser test settled'));
    try { await ownedGate?.close(); }
    finally {
      try { await page.close(); await native?.shutdown(); }
      finally { await fixture.stop(passed); }
    }
  }
});
